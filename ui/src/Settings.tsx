import { useEffect, useState } from "react";
import {
  fetchAlerts,
  saveAlerts,
  testAlert,
  fetchLabels,
  saveLabels,
  type AlertsView,
  type AlertsUpdate,
  type EmailUpdate,
  type LabelMap,
} from "./api";

/** Editable form state for the alerts sub-section. All strings so inputs are
 *  controlled; secrets (slack webhook, smtp pass) are write-only — they start
 *  blank and are only sent on save if the user typed something. */
interface AlertsForm {
  slack: string;
  webhook: string;
  from: string;
  to: string;
  smtp_host: string;
  smtp_port: string;
  smtp_user: string;
  smtp_pass: string;
}

const BLANK_ALERTS: AlertsForm = {
  slack: "",
  webhook: "",
  from: "",
  to: "",
  smtp_host: "",
  smtp_port: "",
  smtp_user: "",
  smtp_pass: "",
};

type Note = { kind: "ok" | "bad"; text: string } | null;

function noteStyle(n: Exclude<Note, null>) {
  return { color: n.kind === "ok" ? "var(--good)" : "var(--bad)" };
}

function AlertsSection() {
  const [view, setView] = useState<AlertsView | null>(null);
  const [form, setForm] = useState<AlertsForm>({ ...BLANK_ALERTS });
  const [note, setNote] = useState<Note>(null);
  const [testNote, setTestNote] = useState<Note>(null);

  const load = () =>
    fetchAlerts().then((v) => {
      setView(v);
      // Pre-fill non-secret fields; leave write-only secrets blank.
      setForm({
        slack: "",
        webhook: "",
        from: v.email?.from ?? "",
        to: (v.email?.to ?? []).join(", "),
        smtp_host: v.email?.smtp_host ?? "",
        smtp_port: v.email != null ? String(v.email.smtp_port) : "",
        smtp_user: v.email?.smtp_user ?? "",
        smtp_pass: "",
      });
    });

  useEffect(() => {
    load();
  }, []);

  const set = (k: keyof AlertsForm, val: string) => setForm((f) => ({ ...f, [k]: val }));

  const save = async () => {
    setNote(null);
    const update: AlertsUpdate = {};

    // Only include the slack webhook if the user typed one — otherwise omit
    // it so the backend keeps the existing webhook.
    if (form.slack.trim()) update.slack_webhook = form.slack.trim();

    // Same write-only rule for the generic HTTP webhook URL.
    if (form.webhook.trim()) update.webhook_url = form.webhook.trim();

    // The email block is sent whole only if any email field is filled. The
    // non-secret fields go as-is; the password is included only when typed.
    const anyEmail = [form.from, form.to, form.smtp_host, form.smtp_port, form.smtp_user, form.smtp_pass]
      .some((s) => s.trim() !== "");
    if (anyEmail) {
      // Strict: all-digits only. Rejects "587abc" (parseInt would accept 587)
      // and "" (Number("") would be 0); both fall through to the NaN guard below.
      const portStr = form.smtp_port.trim();
      const port = /^\d+$/.test(portStr) ? Number(portStr) : NaN;
      if (!form.from.trim() || !form.to.trim() || !form.smtp_host.trim() || Number.isNaN(port)) {
        setNote({ kind: "bad", text: "email needs from, to, smtp host, and a numeric port" });
        return;
      }
      const email: EmailUpdate = {
        from: form.from.trim(),
        to: form.to.split(",").map((s) => s.trim()).filter(Boolean),
        smtp_host: form.smtp_host.trim(),
        smtp_port: port,
        smtp_user: form.smtp_user.trim() || null,
      };
      // Include the password ONLY if typed; omit it to keep the existing one.
      if (form.smtp_pass) email.smtp_pass = form.smtp_pass;
      update.email = email;
    }

    try {
      await saveAlerts(update);
      setNote({ kind: "ok", text: "Saved." });
      await load(); // refresh has_* indicators and clear write-only fields
    } catch (e) {
      setNote({ kind: "bad", text: String(e instanceof Error ? e.message : e) });
    }
  };

  const runTest = async () => {
    setTestNote(null);
    try {
      const res = await testAlert();
      setTestNote({ kind: res.ok ? "ok" : "bad", text: res.detail || (res.ok ? "ok" : "failed") });
    } catch (e) {
      setTestNote({ kind: "bad", text: String(e instanceof Error ? e.message : e) });
    }
  };

  return (
    <div>
      <h3 className="section-title">Alert channels</h3>

      <div className="item">
        <div className="chips" style={{ alignItems: "center" }}>
          <input
            className="chip"
            style={{ minWidth: 280 }}
            placeholder={view?.has_slack_webhook ? "leave blank to keep" : "Slack webhook URL"}
            value={form.slack}
            onChange={(e) => set("slack", e.target.value)}
          />
          {view?.has_slack_webhook && <span className="chip">•••• set</span>}
        </div>

        <div className="chips" style={{ alignItems: "center", marginTop: 12 }}>
          <input
            className="chip"
            style={{ minWidth: 280 }}
            placeholder={view?.has_webhook_url ? "leave blank to keep" : "Webhook URL (PagerDuty/Discord/n8n)"}
            value={form.webhook}
            onChange={(e) => set("webhook", e.target.value)}
          />
          {view?.has_webhook_url && <span className="chip">•••• set</span>}
        </div>

        <div className="chips" style={{ alignItems: "center", marginTop: 12 }}>
          <input
            className="chip"
            placeholder="from"
            value={form.from}
            onChange={(e) => set("from", e.target.value)}
          />
          <input
            className="chip"
            style={{ minWidth: 200 }}
            placeholder="to (comma-separated)"
            value={form.to}
            onChange={(e) => set("to", e.target.value)}
          />
          <input
            className="chip"
            placeholder="smtp host"
            value={form.smtp_host}
            onChange={(e) => set("smtp_host", e.target.value)}
          />
          <input
            className="chip"
            style={{ width: 80 }}
            placeholder="port"
            value={form.smtp_port}
            onChange={(e) => set("smtp_port", e.target.value)}
          />
          <input
            className="chip"
            placeholder="smtp user (opt)"
            value={form.smtp_user}
            onChange={(e) => set("smtp_user", e.target.value)}
          />
          <input
            className="chip"
            type="password"
            placeholder={view?.email?.has_smtp_pass ? "leave blank to keep" : "smtp password"}
            value={form.smtp_pass}
            onChange={(e) => set("smtp_pass", e.target.value)}
          />
          {view?.email?.has_smtp_pass && <span className="chip">•••• set</span>}
        </div>

        <div className="item-actions">
          <button className="btn btn-primary" onClick={save}>
            Save alerts
          </button>
          <button className="btn" onClick={runTest}>
            Send test alert
          </button>
        </div>
        {note && <div className="item-note" style={noteStyle(note)}>{note.text}</div>}
        {testNote && <div className="item-note" style={noteStyle(testNote)}>{testNote.text}</div>}
      </div>
    </div>
  );
}

/** A single editable label row. `key` is the exec-substring, `value` the label.
 *  `id` is a stable React key so removing a mid-list row doesn't re-index the
 *  remaining rows' keys (which would remount inputs and drop focus/cursor). */
interface LabelRow {
  id: number;
  key: string;
  value: string;
}

let nextLabelId = 0;

function LabelsSection() {
  const [rows, setRows] = useState<LabelRow[]>([]);
  const [note, setNote] = useState<Note>(null);

  const load = () =>
    fetchLabels().then((m) =>
      setRows(Object.entries(m).map(([key, value]) => ({ id: nextLabelId++, key, value }))),
    );

  useEffect(() => {
    load();
  }, []);

  const setRow = (i: number, k: keyof LabelRow, val: string) =>
    setRows((rs) => rs.map((r, idx) => (idx === i ? { ...r, [k]: val } : r)));

  const addRow = () => setRows((rs) => [...rs, { id: nextLabelId++, key: "", value: "" }]);
  const removeRow = (i: number) => setRows((rs) => rs.filter((_, idx) => idx !== i));

  const save = async () => {
    setNote(null);
    const map: LabelMap = {};
    for (const r of rows) {
      const key = r.key.trim();
      if (key) map[key] = r.value.trim();
    }
    try {
      await saveLabels(map);
      setNote({ kind: "ok", text: "Saved." });
      await load();
    } catch (e) {
      setNote({ kind: "bad", text: String(e instanceof Error ? e.message : e) });
    }
  };

  return (
    <div style={{ marginTop: 20 }}>
      <h3 className="section-title">App labels</h3>
      <p className="empty" style={{ padding: "0 0 12px" }}>
        Map an exec-path substring to a friendly app label shown in spend views.
      </p>

      {rows.map((r, i) => (
        <div className="chips" key={r.id} style={{ alignItems: "center", marginBottom: 8 }}>
          <input
            className="chip"
            style={{ minWidth: 200 }}
            placeholder="exec substring"
            value={r.key}
            onChange={(e) => setRow(i, "key", e.target.value)}
          />
          <input
            className="chip"
            style={{ minWidth: 200 }}
            placeholder="label"
            value={r.value}
            onChange={(e) => setRow(i, "value", e.target.value)}
          />
          <button className="btn btn-danger" onClick={() => removeRow(i)}>
            Remove
          </button>
        </div>
      ))}

      <div className="item-actions">
        <button className="btn" onClick={addRow}>
          Add label
        </button>
        <button className="btn btn-primary" onClick={save}>
          Save labels
        </button>
      </div>
      {note && <div className="item-note" style={noteStyle(note)}>{note.text}</div>}
    </div>
  );
}

export function Settings() {
  return (
    <div className="card flush">
      <div className="card-h">
        <h2>Settings</h2>
      </div>
      <AlertsSection />
      <LabelsSection />
    </div>
  );
}
