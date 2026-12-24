import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { CircleAlert, LoaderCircle, RefreshCw } from "lucide-react";
import type { Baby, CareRecord, EditorState, Page } from "./types";
import { api, errorMessage } from "./lib/api";
import { Sidebar } from "./components/Sidebar";
import { RecordEditor } from "./components/RecordEditor";
import { recordTitle } from "./components/RecordBits";
import { ConfirmDialog, ToastProvider, useToast } from "./components/ui";
import { Onboarding } from "./pages/Onboarding";
import { Dashboard } from "./pages/Dashboard";
import { GrowthPage } from "./pages/Growth";
import { RecordsPage } from "./pages/Records";
import { CheckupsPage } from "./pages/Checkups";
import { BotPage } from "./pages/Bot";
import { ProfilePage } from "./pages/Profile";

function BootScreen({ error, onRetry }: { error?: string | null; onRetry?: () => void }) {
  return (
    <div className="boot-screen">
      <div className="boot-glow" />
      <img src="/icon.png" alt="" className="boot-icon" />
      <h1>宝宝成长记录</h1>
      {error ? (
        <>
          <p className="boot-error"><CircleAlert size={17} />{error}</p>
          <button type="button" className="btn btn-primary" onClick={onRetry}>
            <RefreshCw size={16} />再试一次
          </button>
        </>
      ) : (
        <p className="boot-loading"><LoaderCircle size={18} className="spin" />正在打开你的成长手账…</p>
      )}
    </div>
  );
}

function AppInner() {
  const { notify } = useToast();
  const [baby, setBaby] = useState<Baby | null | undefined>(undefined);
  const [bootError, setBootError] = useState<string | null>(null);
  const [page, setPage] = useState<Page>("today");
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<CareRecord | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [refreshKey, setRefreshKey] = useState(0);

  const loadBaby = useCallback(async () => {
    setBootError(null);
    try {
      const profile = await api.getBaby();
      setBaby(profile);
    } catch (err) {
      setBootError(errorMessage(err));
    }
  }, []);

  useEffect(() => {
    void loadBaby();
  }, [loadBaby]);

  // Keep the screen fresh when records arrive through QQ while the app is open.
  useEffect(() => {
    if (!baby) return;
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") setRefreshKey((value) => value + 1);
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [baby]);

  const bumpRefresh = useCallback(() => setRefreshKey((value) => value + 1), []);

  // The background sync loop emits this right after a pull/merge/upload. Also
  // refresh once immediately after subscribing to catch a startup sync that
  // completed between the initial page fetch and listener registration.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    // Only bump refreshKey; calling loadBaby here would reset an in-progress
    // edit of the baby profile whenever the sync-loop emits an event.
    const refresh = () => { if (!disposed) bumpRefresh(); };
    listen("cloud-synced", refresh)
      .then((dispose) => {
        if (disposed) dispose();
        else { unlisten = dispose; refresh(); }
      })
      .catch(() => { refresh(); });
    return () => { disposed = true; if (unlisten) unlisten(); };
  }, [bumpRefresh]);

  const openEditor = useCallback((state: EditorState) => setEditor(state), []);
  const editRecord = useCallback((record: CareRecord) => setEditor({ mode: "edit", record }), []);
  const requestDelete = useCallback((record: CareRecord) => setDeleteTarget(record), []);

  const confirmDelete = async () => {
    if (!deleteTarget || deleting) return;
    setDeleting(true);
    try {
      await api.deleteRecord(deleteTarget.id);
      notify("这条记录已删除");
      setDeleteTarget(null);
      bumpRefresh();
    } catch (err) {
      notify(errorMessage(err), "error");
    } finally {
      setDeleting(false);
    }
  };

  const handleBabyUpdated = (updated: Baby) => {
    setBaby(updated);
    bumpRefresh();
  };

  const handleCleared = () => {
    setEditor(null);
    setDeleteTarget(null);
    setBaby(null);
    setPage("today");
    bumpRefresh();
  };

  if (baby === undefined) {
    return <BootScreen error={bootError} onRetry={bootError ? loadBaby : undefined} />;
  }
  if (baby === null) {
    return (
      <Onboarding
        onReady={(created) => {
          setBaby(created);
          setPage("today");
          bumpRefresh();
        }}
      />
    );
  }

  const renderPage = () => {
    switch (page) {
      case "today":
        return (
          <Dashboard
            baby={baby}
            refreshKey={refreshKey}
            openEditor={openEditor}
            onEditRecord={editRecord}
            onDeleteRecord={requestDelete}
            onNavigate={setPage}
          />
        );
      case "growth":
        return <GrowthPage baby={baby} refreshKey={refreshKey} openEditor={openEditor} onNavigate={setPage} />;
      case "records":
        return (
          <RecordsPage
            baby={baby}
            refreshKey={refreshKey}
            openEditor={openEditor}
            onEditRecord={editRecord}
            onDeleteRecord={requestDelete}
          />
        );
      case "checkups":
        return <CheckupsPage baby={baby} refreshKey={refreshKey} />;
      case "bot":
        return <BotPage baby={baby} />;
      case "profile":
        return (
          <ProfilePage
            baby={baby}
            refreshKey={refreshKey}
            onUpdated={handleBabyUpdated}
            onCleared={handleCleared}
            onDataChanged={() => {
              void loadBaby();
              bumpRefresh();
            }}
          />
        );
    }
  };

  return (
    <div className="app-shell">
      <Sidebar activePage={page} onNavigate={setPage} baby={baby} />
      <main className="main">
        <div className="main-scroll" key={page}>
          {renderPage()}
        </div>
      </main>

      {editor && (
        <RecordEditor
          editor={editor}
          onClose={() => setEditor(null)}
          onSaved={() => {
            setEditor(null);
            bumpRefresh();
          }}
        />
      )}

      <ConfirmDialog
        open={Boolean(deleteTarget)}
        title="删除这条记录？"
        description={
          <div>
            <p>将删除这条记录：</p>
            <div className="confirm-record-summary">{deleteTarget ? recordTitle(deleteTarget) : ""}</div>
            <p>删除后当天的统计会同步更新，且无法恢复。</p>
          </div>
        }
        confirmLabel="删除记录"
        cancelLabel="保留记录"
        danger
        busy={deleting}
        onCancel={() => {
          if (!deleting) setDeleteTarget(null);
        }}
        onConfirm={() => void confirmDelete()}
      />
    </div>
  );
}

export default function App() {
  return (
    <ToastProvider>
      <AppInner />
    </ToastProvider>
  );
}
