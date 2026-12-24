#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Independent compressed offline archive for 宝宝成长记录 server snapshots.

The gateway keeps only its most recent 8 rolling database backups. This timer-
driven job takes a lock-consistent copy of current.db, verifies its sha256 and
SQLite integrity, bundles it with every referenced checkup attachment (files
are content-addressed by sha256) into one tar.gz, writes a manifest and keeps
the most recent 30 distinct snapshots. The archive lives outside the live dir.

Run as root: python3 archive_snapshots.py [--force]
Environment overrides (for testing): BABY_GROWTH_CLOUD_BASE,
BABY_GROWTH_ARCHIVE_DIR, BABY_GROWTH_ARCHIVE_KEEP.
"""
import datetime
try:
    import fcntl
except ImportError:  # Windows local test only; the server is Linux and always locks.
    fcntl = None
import hashlib
import io
import json
import os
import sqlite3
import sys
import tarfile
import tempfile
import time

BASE = os.environ.get("BABY_GROWTH_CLOUD_BASE", "/var/lib/baby-growth-cloud")
ARCHIVE_DIR = os.environ.get("BABY_GROWTH_ARCHIVE_DIR", "/var/backups/baby-growth-cloud")
KEEP = max(1, int(os.environ.get("BABY_GROWTH_ARCHIVE_KEEP", "30")))
INDEX = os.path.join(ARCHIVE_DIR, "index.json")
LOCK = os.path.join(BASE, "gateway.lock")
FILES_DIR = os.path.join(BASE, "files")


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        while True:
            block = handle.read(1024 * 1024)
            if not block:
                break
            digest.update(block)
    return digest.hexdigest()


def atomic_json(path, obj):
    tmp = path + ".tmp.%d" % os.getpid()
    with open(tmp, "w", encoding="utf-8") as handle:
        json.dump(obj, handle, ensure_ascii=False, indent=2)
        handle.write("\n")
        handle.flush()
        os.fsync(handle.fileno())
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)


def load_index():
    try:
        with open(INDEX, "r", encoding="utf-8") as handle:
            value = json.load(handle)
        return value if isinstance(value, list) else []
    except (OSError, ValueError):
        return []


def referenced_files(db_path):
    conn = sqlite3.connect("file:%s?mode=ro" % db_path, uri=True)
    try:
        has_table = conn.execute("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='checkup_files'").fetchone()[0]
        if not has_table:
            return []
        rows = conn.execute("SELECT sha256, MAX(size_bytes) FROM checkup_files GROUP BY sha256 ORDER BY sha256").fetchall()
        return [(str(row[0]), int(row[1] or 0)) for row in rows]
    finally:
        conn.close()


def add_bytes(zf, name, data, mtime):
    info = tarfile.TarInfo(name=name)
    info.size = len(data)
    info.mtime = int(mtime)
    info.mode = 0o600
    zf.addfile(info, io.BytesIO(data))


def verify_archive(path, expected_sha, expected_count):
    """Read the tar.gz, verify DB bytes + SQLite + every referenced attachment."""
    fd, tmp_db = tempfile.mkstemp(prefix="baby-growth-archive-check-", suffix=".db")
    os.close(fd)
    try:
        with tarfile.open(path, "r:gz") as zf:
            names = set(zf.getnames())
            for required in ("manifest.json", "current.db"):
                if required not in names:
                    raise RuntimeError("归档缺少 %s" % required)
            src = zf.extractfile("current.db")
            with open(tmp_db, "wb") as handle:
                while True:
                    block = src.read(1024 * 1024)
                    if not block:
                        break
                    handle.write(block)
            if sha256_file(tmp_db) != expected_sha:
                raise RuntimeError("归档解压后的 current.db 的 sha256 与原快照不一致")
            conn = sqlite3.connect("file:%s?mode=ro" % tmp_db, uri=True)
            try:
                check = conn.execute("PRAGMA quick_check").fetchone()[0]
                if check != "ok":
                    raise RuntimeError("归档 SQLite quick_check 未通过：%s" % check)
                tables = set(row[0] for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'"))
                if not {"babies", "care_records", "settings"}.issubset(tables):
                    raise RuntimeError("归档缺少必要的应用数据表")
                count = int(conn.execute("SELECT COUNT(*) FROM care_records").fetchone()[0])
                if count != expected_count:
                    raise RuntimeError("归档记录数不一致：期望 %s，实际 %s" % (expected_count, count))
            finally:
                conn.close()
            for sha, size in referenced_files(tmp_db):
                member = "files/" + sha
                if member not in names:
                    raise RuntimeError("归档缺少体检附件 %s" % sha)
                fobj = zf.extractfile(member)
                digest = hashlib.sha256()
                total = 0
                while True:
                    block = fobj.read(1024 * 1024)
                    if not block:
                        break
                    digest.update(block)
                    total += len(block)
                if total != size or digest.hexdigest() != sha:
                    raise RuntimeError("归档中的体检附件校验失败：%s" % sha)
            return count
    finally:
        try: os.unlink(tmp_db)
        except OSError: pass


def main():
    force = "--force" in sys.argv[1:]
    os.makedirs(ARCHIVE_DIR, mode=0o700, exist_ok=True)
    os.chmod(ARCHIVE_DIR, 0o700)
    lock = os.open(LOCK, os.O_CREAT | os.O_RDWR, 0o600)
    if fcntl is not None:
        fcntl.flock(lock, fcntl.LOCK_EX)
    try:
        with open(os.path.join(BASE, "meta.json"), "r", encoding="utf-8") as handle:
            meta = json.load(handle)
        meta_raw = open(os.path.join(BASE, "meta.json"), "rb").read()
        with open(os.path.join(BASE, "current.db"), "rb") as handle:
            data = handle.read()
        digest = sha256_bytes(data)
        if digest != meta.get("sha256"):
            raise RuntimeError("current.db 与 meta.json 的 sha256 不一致，已拒绝归档")
        revision = int(meta.get("revision") or 0)
        if revision <= 0:
            print(json.dumps({"ok": True, "archived": False, "reason": "empty"}, ensure_ascii=False))
            return 0
        index = load_index()
        if index and index[-1].get("sha256") == digest and not force:
            print(json.dumps({"ok": True, "archived": False, "reason": "unchanged", "revision": revision, "sha256": digest}, ensure_ascii=False))
            return 0

        fd, tmp_db = tempfile.mkstemp(prefix="baby-growth-archive-source-", suffix=".db")
        os.close(fd)
        try:
            with open(tmp_db, "wb") as handle:
                handle.write(data)
            refs = referenced_files(tmp_db)
        finally:
            try: os.unlink(tmp_db)
            except OSError: pass

        # Verify every attachment before writing anything to the archive.
        attachments = []
        for sha, size in refs:
            path = os.path.join(FILES_DIR, sha)
            if not os.path.isfile(path):
                raise RuntimeError("当前快照引用的体检附件不在文件仓：%s" % sha)
            if os.path.getsize(path) != size:
                raise RuntimeError("体检附件大小与快照索引不一致：%s" % sha)
            if sha256_file(path) != sha:
                raise RuntimeError("体检附件校验失败：%s" % sha)
            attachments.append((sha, size, path))

        now = datetime.datetime.now().astimezone()
        stamp = now.strftime("%Y%m%d-%H%M%S")
        filename = "baby-growth-rev%06d-%s.tar.gz" % (revision, stamp)
        target = os.path.join(ARCHIVE_DIR, filename)
        serial = 1
        while os.path.exists(target):
            serial += 1
            filename = "baby-growth-rev%06d-%s-%d.tar.gz" % (revision, stamp, serial)
            target = os.path.join(ARCHIVE_DIR, filename)
        tmp = target + ".tmp.%d" % os.getpid()
        try:
            manifest = {
                "format": "baby-growth-checkup-archive-v1",
                "revision": revision,
                "createdAt": now.isoformat(timespec="seconds"),
                "snapshotSavedAt": meta.get("savedAt"),
                "snapshotSha256": digest,
                "recordCount": int(meta.get("recordCount") or 0),
                "attachments": [{"sha256": sha, "size": size} for sha, size, _ in attachments],
            }
            with tarfile.open(tmp, "w:gz") as zf:
                add_bytes(zf, "manifest.json", json.dumps(manifest, ensure_ascii=False, indent=2).encode("utf-8"), now.timestamp())
                add_bytes(zf, "meta.json", meta_raw, now.timestamp())
                add_bytes(zf, "current.db", data, now.timestamp())
                for sha, _size, path in attachments:
                    zf.add(path, arcname="files/" + sha, recursive=False)
            os.chmod(tmp, 0o600)
            count = verify_archive(tmp, digest, int(meta.get("recordCount") or 0))
            os.replace(tmp, target)
        finally:
            if os.path.exists(tmp):
                os.unlink(tmp)

        archive_sha = sha256_file(target)
        archive_bytes = os.path.getsize(target)
        entry = {
            "archive": filename,
            "format": "tar.gz-bundle-v1",
            "revision": revision,
            "snapshotSavedAt": meta.get("savedAt"),
            "archivedAt": now.isoformat(timespec="seconds"),
            "sha256": digest,
            "archiveSha256": archive_sha,
            "bytes": len(data),
            "archiveBytes": archive_bytes,
            "recordCount": count,
            "attachmentCount": len(attachments),
            "attachmentBytes": sum(size for _, size, _ in attachments),
        }
        index.append(entry)
        removed = []
        while len(index) > KEEP:
            old = index.pop(0)
            old_name = os.path.basename(str(old.get("archive") or ""))
            old_path = os.path.join(ARCHIVE_DIR, old_name)
            if old_name and os.path.dirname(old_path) == ARCHIVE_DIR:
                try:
                    os.remove(old_path)
                    removed.append(old_name)
                except FileNotFoundError:
                    pass
        atomic_json(INDEX, index)
        print(json.dumps({"ok": True, "archived": True, "archive": target, "revision": revision, "recordCount": count, "bytes": len(data), "archiveBytes": archive_bytes, "attachments": len(attachments), "removedOld": removed}, ensure_ascii=False))
        return 0
    finally:
        if fcntl is not None:
            try: fcntl.flock(lock, fcntl.LOCK_UN)
            except OSError: pass
        os.close(lock)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print("baby-growth archive failed: %s" % exc, file=sys.stderr)
        sys.exit(1)
