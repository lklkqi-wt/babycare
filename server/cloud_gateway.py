#!/usr/bin/python3
# -*- coding: utf-8 -*-
"""Small, SSH-forced-command-only storage gateway for 宝宝成长记录.

It is NOT an HTTP server. sshd runs this script because the dedicated key
in /root/.ssh/authorized_keys has a forced command. The script understands:
  status                 -> JSON metadata
  download               -> JSON envelope with base64 snapshot
  upload <expectedRev>   -> reads JSON envelope from stdin, validates and stores
  list-blobs / get-blob <sha> / put-blob <sha> -> content-addressed checkup attachments
Only a single SQLite snapshot (plus previous backups) and immutable attachment
blobs are stored. All data stays in /var/lib/baby-growth-cloud, owned by root, mode 700.
"""
import base64
import binascii
import datetime
import fcntl
import hashlib
import json
import os
import shutil
import sqlite3
import sys
import tempfile
import traceback

BASE = "/var/lib/baby-growth-cloud"
CURRENT = os.path.join(BASE, "current.db")
META = os.path.join(BASE, "meta.json")
BACKUPS = os.path.join(BASE, "backups")
FILES_DIR = os.path.join(BASE, "files")
LOCK = os.path.join(BASE, "gateway.lock")
BIND_FILE = os.path.join(BASE, "bind-code.json")
ERROR_LOG = os.path.join(BASE, "gateway-errors.log")
MAX_BYTES = 40 * 1024 * 1024
MAX_BACKUPS = 8
MAX_BLOB_BYTES = 25 * 1024 * 1024


def now_iso():
    return datetime.datetime.now().astimezone().isoformat(timespec="seconds")


def emit(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False))
    sys.stdout.write("\n")
    sys.stdout.flush()


def error(message, code="error"):
    emit({"ok": False, "code": code, "message": message})
    sys.exit(0)


def load_meta():
    try:
        with open(META, "r", encoding="utf-8") as handle:
            return json.load(handle)
    except (OSError, ValueError):
        return {"revision": 0, "savedAt": None, "sha256": None, "size": 0, "device": None}


def write_json_atomic(path, obj):
    tmp = path + ".new.%d" % os.getpid()
    with open(tmp, "w", encoding="utf-8") as handle:
        json.dump(obj, handle, ensure_ascii=False, separators=(",", ":"))
        handle.flush()
        os.fsync(handle.fileno())
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)


def valid_db(path):
    """Return (ok, message, record_count)."""
    with open(path, "rb") as handle:
        header = handle.read(16)
    if header != b"SQLite format 3\x00":
        return False, "上传的内容不是 SQLite 数据库快照。", 0
    try:
        conn = sqlite3.connect("file:%s?mode=ro" % path, uri=True)
        try:
            check = conn.execute("PRAGMA quick_check").fetchone()[0]
            if check != "ok":
                return False, "SQLite quick_check 未通过：%s" % check, 0
            tables = set(row[0] for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'"))
            required = {"babies", "care_records", "settings"}
            if not required.issubset(tables):
                return False, "快照缺少必要的应用数据表。", 0
            count = conn.execute("SELECT COUNT(*) FROM care_records").fetchone()[0]
            return True, "ok", int(count)
        finally:
            conn.close()
    except Exception as exc:
        return False, "无法读取 SQLite 快照：%s" % exc, 0


def cmd_status():
    meta = load_meta()
    has_data = os.path.exists(CURRENT) and int(meta.get("revision") or 0) > 0
    emit({
        "ok": True,
        "hasData": bool(has_data),
        "revision": int(meta.get("revision") or 0),
        "savedAt": meta.get("savedAt"),
        "sha256": meta.get("sha256"),
        "size": int(meta.get("size") or 0),
        "device": meta.get("device"),
    })


def cmd_download():
    meta = load_meta()
    if int(meta.get("revision") or 0) <= 0 or not os.path.exists(CURRENT):
        error("服务器上还没有数据快照。", "empty")
    with open(CURRENT, "rb") as handle:
        data = handle.read(MAX_BYTES + 1)
    if len(data) > MAX_BYTES:
        error("服务器上的快照超过大小上限。", "corrupt")
    digest = hashlib.sha256(data).hexdigest()
    if digest != meta.get("sha256"):
        error("服务器快照校验值与记录不一致，已拒绝下发。", "corrupt")
    emit({
        "ok": True,
        "revision": int(meta.get("revision") or 0),
        "savedAt": meta.get("savedAt"),
        "sha256": digest,
        "size": len(data),
        "device": meta.get("device"),
        "dataBase64": base64.b64encode(data).decode("ascii"),
    })


def rotate_backups():
    try:
        files = sorted((name for name in os.listdir(BACKUPS) if name.endswith(".db")), reverse=True)
        for name in files[MAX_BACKUPS:]:
            os.remove(os.path.join(BACKUPS, name))
    except OSError:
        pass



def valid_sha_name(value):
    return len(value) == 64 and all(ch in "0123456789abcdef" for ch in value)


def cmd_list_blobs():
    """List content-addressed checkup attachments already stored on the server."""
    blobs = {}
    try:
        for name in os.listdir(FILES_DIR):
            if valid_sha_name(name):
                try:
                    blobs[name] = os.path.getsize(os.path.join(FILES_DIR, name))
                except OSError:
                    pass
    except FileNotFoundError:
        pass
    emit({"ok": True, "blobs": blobs})


def cmd_get_blob(sha):
    """Return a checkup attachment as a JSON/base64 envelope, verifying its sha."""
    if not valid_sha_name(sha):
        error("附件校验值格式无效。", "invalid")
    path = os.path.join(FILES_DIR, sha)
    try:
        with open(path, "rb") as handle:
            data = handle.read(MAX_BLOB_BYTES + 1)
    except FileNotFoundError:
        error("服务器上还没有这个体检附件。", "missing")
    if len(data) > MAX_BLOB_BYTES:
        error("服务器上的体检附件大小异常。", "corrupt")
    if hashlib.sha256(data).hexdigest() != sha:
        error("服务器上的体检附件校验失败。", "corrupt")
    emit({"ok": True, "sha256": sha, "size": len(data), "dataBase64": base64.b64encode(data).decode("ascii")})


def cmd_put_blob(sha):
    """Store an immutable checkup attachment. Content is addressed by sha256."""
    if not valid_sha_name(sha):
        error("附件校验值格式无效。", "invalid")
    data = sys.stdin.buffer.read(MAX_BLOB_BYTES + 1)
    if not data:
        error("上传的体检附件为空。", "invalid")
    if len(data) > MAX_BLOB_BYTES:
        error("体检附件超过服务器单文件大小上限。", "invalid")
    if hashlib.sha256(data).hexdigest() != sha:
        error("体检附件 SHA-256 校验失败，已拒绝保存。", "invalid")
    os.makedirs(FILES_DIR, mode=0o700, exist_ok=True)
    dest = os.path.join(FILES_DIR, sha)
    if os.path.isfile(dest):
        emit({"ok": True, "sha256": sha, "size": len(data), "already": True})
        return
    tmp = dest + ".new.%d" % os.getpid()
    with open(tmp, "wb") as handle:
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
    os.chmod(tmp, 0o600)
    os.replace(tmp, dest)
    emit({"ok": True, "sha256": sha, "size": len(data), "already": False})


def cmd_set_bind_code():
    """Desktop-generated one-time binding code, shared with the 24/7 worker."""
    try:
        payload = json.loads(sys.stdin.buffer.read(65536).decode("utf-8"))
        code = str(payload.get("code") or "")
        expires_at = str(payload.get("expiresAt") or "") or str(payload.get("expires_at") or "")
    except Exception:
        error("绑定码内容格式不正确。", "invalid")
    if len(code) != 6 or not code.isdigit() or not expires_at:
        error("绑定码必须是 6 位数字并带过期时间。", "invalid")
    write_json_atomic(BIND_FILE, {"code": code, "expiresAt": expires_at, "savedAt": now_iso()})
    emit({"ok": True, "code": code, "expiresAt": expires_at})


def cmd_clear_bind_code():
    try:
        os.remove(BIND_FILE)
    except FileNotFoundError:
        pass
    emit({"ok": True})


def cmd_upload(expected):
    try:
        raw = sys.stdin.buffer.read(MAX_BYTES * 2)
        payload = json.loads(raw.decode("utf-8"))
    except Exception:
        error("上传载荷不是有效的 JSON。", "invalid")
    meta = load_meta()
    if int(meta.get("revision") or 0) != expected:
        emit({"ok": False, "code": "conflict", "revision": int(meta.get("revision") or 0), "message": "服务器上的版本已发生变化，请刷新后再试。"})
        return
    try:
        encoded = payload.get("dataBase64") or ""
        data = base64.b64decode(encoded.encode("ascii"), validate=True)
    except (ValueError, binascii.Error, UnicodeEncodeError):
        error("快照 base64 内容无效。", "invalid")
    if len(data) < 100 or len(data) > MAX_BYTES:
        error("快照大小异常。", "invalid")
    tmp = CURRENT + ".new.%d" % os.getpid()
    with open(tmp, "wb") as handle:
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
    os.chmod(tmp, 0o600)
    ok, message, count = valid_db(tmp)
    if not ok:
        try: os.remove(tmp)
        except OSError: pass
        error(message, "invalid")
    digest = hashlib.sha256(data).hexdigest()
    new_rev = int(meta.get("revision") or 0) + 1
    os.makedirs(BACKUPS, exist_ok=True)
    if os.path.exists(CURRENT):
        try:
            shutil.copy2(CURRENT, os.path.join(BACKUPS, "rev-%06d.db" % int(meta.get("revision") or 0)))
            rotate_backups()
        except OSError:
            pass
    os.replace(tmp, CURRENT)
    new_meta = {
        "revision": new_rev,
        "savedAt": str(payload.get("savedAt") or now_iso())[:64],
        "sha256": digest,
        "size": len(data),
        "device": str(payload.get("device") or "")[:120],
        "updatedAt": now_iso(),
        "recordCount": count,
    }
    write_json_atomic(META, new_meta)
    emit({"ok": True, "revision": new_rev, "savedAt": new_meta["savedAt"], "sha256": digest, "size": len(data), "recordCount": count})


def main():
    os.makedirs(BASE, mode=0o700, exist_ok=True)
    os.makedirs(BACKUPS, mode=0o700, exist_ok=True)
    os.makedirs(FILES_DIR, mode=0o700, exist_ok=True)
    command = os.environ.get("SSH_ORIGINAL_COMMAND", "").strip()
    parts = command.split()
    lock = os.open(LOCK, os.O_CREAT | os.O_RDWR, 0o600)
    fcntl.flock(lock, fcntl.LOCK_EX)
    try:
        if parts == ["status"]:
            cmd_status()
        elif parts == ["download"]:
            cmd_download()
        elif parts == ["list-blobs"]:
            cmd_list_blobs()
        elif len(parts) == 2 and parts[0] == "get-blob":
            cmd_get_blob(parts[1])
        elif len(parts) == 2 and parts[0] == "put-blob":
            cmd_put_blob(parts[1])
        elif parts == ["set-bind-code"]:
            cmd_set_bind_code()
        elif parts == ["clear-bind-code"]:
            cmd_clear_bind_code()
        elif len(parts) == 2 and parts[0] == "upload":
            cmd_upload(int(parts[1]))
        else:
            error("这个 SSH 密钥只能用于宝宝成长记录服务器存储同步。", "forbidden")
    except SystemExit:
        raise
    except Exception:
        with open(ERROR_LOG, "a", encoding="utf-8") as handle:
            handle.write(now_iso() + " command=" + command[:80] + "\n" + traceback.format_exc() + "\n")
        error("服务器存储网关内部错误，请稍后再试。", "internal")
    finally:
        try: fcntl.flock(lock, fcntl.LOCK_UN)
        except OSError: pass
        os.close(lock)


if __name__ == "__main__":
    main()