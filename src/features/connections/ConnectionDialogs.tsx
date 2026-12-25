import { AlertTriangle, CheckCircle2, CircleHelp, ExternalLink, Info, KeyRound, Loader2, ShieldAlert, ShieldCheck, XCircle } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { btn, DialogFrame } from "../../components/DialogHost";
import { Choices, Tip } from "../../components/ui";
import { CLOUDS, cloudOf } from "../../lib/cloud";
import { api } from "../../lib/ipc";
import { toastError } from "../../stores/ui";
import type { AuthMethod, ConnectionProfile, NexusError, Protocol, TestReport } from "../../types/nexus";
import { useCloudServices, useConnections } from "../queries";
import { connectAndOpen, refreshConnections } from "./connect";
import { DAV_FIELD_HELP, DAV_HELP_SECTIONS, FIELD_HELP, FTP_FIELD_HELP, FTP_HELP_SECTIONS, HELP_SECTIONS, hostKeyFileFor, CLOUD_FIELD_HELP, DROPBOX_HELP_SECTIONS, GOOGLE_DRIVE_HELP_SECTIONS, ONEDRIVE_HELP_SECTIONS, parseDavAddress, parseQuickAddress, sendsInTheClear, parseS3Address, parseUncAddress, S3_FIELD_HELP, S3_HELP_SECTIONS, SMB_FIELD_HELP, SMB_HELP_SECTIONS } from "./help";
import { GOALS, hostProblem, keyIdProblem, planFor, portProblem, STEP_LABEL, stepProblem, stepsFor, type Goal, type Step } from "./guided";
import { askHostKey, useConnectionDialogs, type ConnectionDialog } from "./store";

const input =
  "h-7 w-full rounded-[3px] border border-field bg-bg-0 px-2 text-[12.5px] text-fg-1 outline-none focus:border-accent aria-[invalid=true]:border-danger";

/** Inline code spans in help text written with `backticks`. */
function Rich({ text }: { text: string }) {
  const parts = text.split(/(`[^`]+`)/g);
  return (
    <>
      {parts.map((p, i) =>
        p.startsWith("`") ? (
          <code key={i} className="rounded-[2px] bg-bg-0 px-1 [overflow-wrap:anywhere] font-mono text-[11px] text-fg-1">
            {p.slice(1, -1)}
          </code>
        ) : (
          <span key={i}>{p}</span>
        ),
      )}
    </>
  );
}

function Field({ label, help, htmlFor, children }: { label: string; help: string; htmlFor: string; children: ReactNode }) {
  return (
    <div>
      <div className="mb-0.5 flex items-center gap-1">
        <label htmlFor={htmlFor} className="text-fg-2">
          {label}
        </label>
        <Tip label={help} side="right">
          <button type="button" aria-label={`About ${label}`} className="text-fg-3 hover:text-fg-1">
            <Info size={11} />
          </button>
        </Tip>
      </div>
      {children}
    </div>
  );
}

function ErrorBox({ error }: { error: NexusError }) {
  const [open, setOpen] = useState(false);
  return (
    <div role="alert" className="rounded-[3px] border border-[color-mix(in_srgb,var(--danger)_45%,transparent)] bg-[color-mix(in_srgb,var(--danger)_10%,var(--bg-1))] p-2 text-[12px]">
      <div className="flex gap-1.5 text-fg-1">
        <AlertTriangle size={13} className="mt-px shrink-0 text-danger" aria-hidden />
        <span>{error.message}</span>
      </div>
      {error.hint && <div className="mt-1 pl-5 text-fg-2">{error.hint}</div>}
      {error.detail && (
        <div className="pl-5">
          <button type="button" className="mt-1 text-[11px] text-fg-3 hover:text-fg-1" onClick={() => setOpen((v) => !v)}>
            {open ? "Hide" : "Show"} technical details
          </button>
          {open && <pre className="mt-1 whitespace-pre-wrap break-all font-mono text-[11px] text-fg-3">{error.detail}</pre>}
        </div>
      )}
    </div>
  );
}

function TestResult({ report, onTrust }: { report: TestReport; onTrust: () => void }) {
  const o = report.outcome;
  return (
    <div className="space-y-1.5" aria-live="polite">
      <ol className="space-y-0.5">
        {report.steps.map((s, i) => (
          <li key={i} className="flex items-start gap-1.5 text-[12px]">
            {s.ok ? <CheckCircle2 size={13} className="mt-px shrink-0 text-success" aria-label="Passed" /> : <XCircle size={13} className="mt-px shrink-0 text-danger" aria-label="Failed" />}
            <span className="w-28 shrink-0 text-fg-1">{s.name}</span>
            <span className="min-w-0 flex-1 break-words text-fg-2">{s.detail}</span>
            <span className="shrink-0 text-[10.5px] text-fg-3">{s.millis} ms</span>
          </li>
        ))}
      </ol>
      {report.ok && <div className="text-[12px] font-medium text-success">Everything works. You can save and connect.</div>}
      {o?.status === "host_key_unknown" && (
        <div className="rounded-[3px] border border-line bg-bg-1 p-2 text-[12px] text-fg-2">
          The server is new to NEXUS. Its key fingerprint is <code className="font-mono text-fg-1">{o.key.fingerprint}</code>.{" "}
          <button type="button" className="text-accent-text hover:underline" onClick={onTrust}>
            Check and trust it…
          </button>
        </div>
      )}
      {o?.status === "host_key_changed" && <ErrorBox error={o.error} />}
      {o?.status === "needs_secret" && (
        <div className="text-[12px] text-warning">{o.rejected ? `The server did not accept that ${o.what}.` : `Enter the ${o.what} to test signing in.`}</div>
      )}
      {report.error && <ErrorBox error={report.error} />}
    </div>
  );
}

function EditorDialog({ d, close }: { d: Extract<ConnectionDialog, { kind: "editor" }>; close: () => void }) {
  const { data: connections = [] } = useConnections();
  const { data: cloud = [] } = useCloudServices();
  const existing = d.initial ? connections.find((c) => c.id === d.initial!.id) : undefined;
  const [f, setF] = useState(() => ({
    protocol: (d.initial?.protocol ?? "sftp") as Protocol,
    name: d.initial?.name ?? "",
    host: d.initial?.host ?? "",
    port: String(d.initial?.port ?? 22),
    username: d.initial?.username ?? "",
    auth: (d.initial?.auth ?? "password") as AuthMethod,
    keyPath: d.initial?.keyPath ?? "",
    startPath: d.initial?.startPath ?? "",
    rememberSecret: d.initial?.rememberSecret ?? false,
  }));
  const [secret, setSecret] = useState("");
  const [quick, setQuick] = useState("");
  const [showHelp, setShowHelp] = useState(!d.initial);
  const [busy, setBusy] = useState<null | "test" | "save">(null);
  const [report, setReport] = useState<TestReport | null>(null);
  const [error, setError] = useState<NexusError | null>(null);
  // Guided Connect for new connections (the last choice is remembered); both modes share the fields above.
  const [mode, setMode] = useState<"guided" | "quick">(() => (d.initial ? "quick" : localStorage.getItem("nexus.connectMode") === "quick" ? "quick" : "guided"));
  const [goal, setGoal] = useState<Goal | null>(null);
  const [step, setStep] = useState<Step>("goal");
  const changeMode = (m: "guided" | "quick") => {
    setMode(m);
    localStorage.setItem("nexus.connectMode", m);
    // Cloud drives have fewer steps than the others.
    if (m === "guided" && (f.protocol === "onedrive" || f.protocol === "dropbox" || f.protocol === "google_drive")) {
      setGoal(f.protocol);
      setStep("finish");
      return;
    }
    if (m === "guided" && goal && cloudOf(goal)) {
      setGoal(null);
      setStep("goal");
      return;
    }
    // Coming back to Guided with fields filled in: skip the question already answered.
    if (m === "guided" && step === "goal" && f.host.trim()) {
      setGoal(f.protocol === "smb" ? "nas" : f.protocol === "webdav" ? "webdav" : f.protocol === "s3" ? "s3" : f.protocol === "sftp" ? "server" : "ftp");
      setStep("where");
    }
  };
  const hostRef = useRef<HTMLInputElement>(null);
  // Web addresses have no Quick connect box: typing goes on in the address box instead.
  const web = f.protocol === "webdav" || f.protocol === "s3";
  useEffect(() => {
    const el = hostRef.current;
    el?.focus();
    el?.setSelectionRange(el.value.length, el.value.length);
  }, [step, mode, web]);

  const set = <K extends keyof typeof f>(k: K, v: (typeof f)[K]) => {
    setF((x) => ({ ...x, [k]: v }));
    setReport(null);
    setError(null);
  };
  const smb = f.protocol === "smb";
  const dav = f.protocol === "webdav";
  const s3 = f.protocol === "s3";
  const drive = cloudOf(f.protocol);
  const ftp = f.protocol === "ftp" || f.protocol === "ftps";
  // WebDAV and S3 addresses have their port in them.
  const portNum = smb ? 445 : dav || s3 || drive ? 443 : Number(f.port);
  const portError = smb || dav || s3 || drive ? null : portProblem(f.port, f.protocol);
  const ready = drive
    ? true
    : smb
    ? f.host.trim() && f.startPath.trim() && (f.auth === "windows" || f.username.trim())
    : dav
    ? !hostProblem(f.host, "webdav") && f.username.trim()
    : s3
    ? !hostProblem(f.host, "s3") && !keyIdProblem(f.username)
    : f.host.trim() && f.username.trim() && !portError && (f.auth === "password" || f.auth === "agent" || (f.auth === "private_key" && f.keyPath.trim()));
  const setProtocol = (p: Protocol) => {
    setF((x) => ({ ...x, protocol: p, auth: p === "smb" ? "windows" : "password", port: p === "smb" ? "445" : p === "webdav" || p === "s3" || cloudOf(p) ? "443" : p === "sftp" ? "22" : "21", startPath: "", rememberSecret: !!cloudOf(p) || (!cloudOf(x.protocol) && x.rememberSecret), host: parseDavAddress(x.host) && p !== "webdav" && p !== "s3" ? "" : x.host }));
    setReport(null);
    setError(null);
  };
  const savedSecretNote = existing?.hasSavedSecret ? "Saved in Windows Credential Manager. Leave empty to keep it." : undefined;

  const profile = (): ConnectionProfile => ({
    id: d.initial?.id ?? 0,
    protocol: f.protocol,
    name: f.name.trim(),
    host: drive ? drive.label : f.host.trim(),
    port: portNum,
    username: drive ? (d.initial?.username ?? "") : smb && f.auth === "windows" ? "" : f.username.trim(),
    auth: f.auth,
    keyPath: f.protocol === "sftp" && f.auth === "private_key" ? f.keyPath.trim() || null : null,
    startPath: f.startPath.trim() || null,
    rememberSecret: f.auth !== "windows" && f.auth !== "agent" && f.rememberSecret,
  });

  const applyQuick = (v: string) => {
    setQuick(v);
    const u = parseUncAddress(v);
    if (u) {
      setF((x) => ({ ...x, protocol: "smb", auth: x.protocol === "smb" ? x.auth : "windows", port: "445", host: u.host, startPath: u.share }));
      setReport(null);
      return;
    }
    const e = parseS3Address(v);
    if (e) {
      setF((x) => ({ ...x, protocol: "s3", auth: "password", port: "443", host: e, startPath: "" }));
      setReport(null);
      return;
    }
    const w = parseDavAddress(v);
    if (w) {
      setF((x) => ({ ...x, protocol: "webdav", auth: "password", port: "443", host: w, startPath: "" }));
      setReport(null);
      return;
    }
    const q = parseQuickAddress(v);
    if (!q) return;
    // An FTP address is tried with encryption, whatever it says; without it only when chosen.
    const scheme = /^(\w+):\/\//.exec(v.trim())?.[1]?.toLowerCase();
    const to = scheme?.startsWith("ftp") ? (ftp ? f.protocol : "ftps") : scheme === "sftp" || scheme === "ssh" ? "sftp" : null;
    if (to && to !== f.protocol) setProtocol(to);
    setF((x) => ({ ...x, host: q.host, port: q.port ? String(q.port) : x.port, username: q.username ?? x.username, startPath: q.startPath ?? x.startPath }));
    setReport(null);
  };

  const test = async () => {
    setBusy("test");
    setError(null);
    try {
      setReport(await api.connectionTest(profile(), secret || null));
    } catch (e) {
      setError(e as NexusError);
    } finally {
      setBusy(null);
    }
  };

  const trustFromTest = async () => {
    const o = report?.outcome;
    if (o?.status !== "host_key_unknown") return;
    if ((await askHostKey(o.key, f.name || f.host)) !== "trust") return;
    try {
      await api.hostKeyTrust(o.key.host, o.key.port, o.key.fingerprint);
      await test();
    } catch (e) {
      toastError(e, "Couldn't save the server key");
    }
  };

  const save = async (andConnect: boolean) => {
    setBusy("save");
    setError(null);
    try {
      const saved = await api.connectionSave(profile(), f.rememberSecret && secret ? secret : null);
      refreshConnections();
      close();
      if (andConnect) connectAndOpen(saved.id, false, secret ? { secret, remember: f.rememberSecret } : undefined);
    } catch (e) {
      setError(e as NexusError);
    } finally {
      setBusy(null);
    }
  };

  const secretLabel = s3 ? "Secret access key" : f.auth === "private_key" ? "Key passphrase" : "Password";
  const helpSections = smb ? SMB_HELP_SECTIONS : dav ? DAV_HELP_SECTIONS : s3 ? S3_HELP_SECTIONS : f.protocol === "onedrive" ? ONEDRIVE_HELP_SECTIONS : f.protocol === "dropbox" ? DROPBOX_HELP_SECTIONS : f.protocol === "google_drive" ? GOOGLE_DRIVE_HELP_SECTIONS : ftp ? FTP_HELP_SECTIONS : HELP_SECTIONS;
  const rememberBox = (
    <label className="flex cursor-pointer items-start gap-1.5 text-fg-1">
      <input type="checkbox" className="mt-0.5 accent-[var(--accent)]" checked={f.rememberSecret} onChange={(e) => set("rememberSecret", e.target.checked)} />
      <span>
        Remember the {drive ? "sign-in" : f.protocol !== "sftp" && !s3 ? "password" : secretLabel.toLowerCase()} in Windows Credential Manager
        <span className="block text-[11px] text-fg-3">{f.rememberSecret ? (drive ? CLOUD_FIELD_HELP.remember : FIELD_HELP.remember) : existing?.hasSavedSecret ? "The saved one will be removed when you save." : drive ? "You'll sign in again each time NEXUS starts." : "You'll be asked each time you connect."}</span>
      </span>
    </label>
  );
  const secretInput = (placeholder: string) => (
    <input
      id="c-secret"
      type="password"
      className={input}
      autoComplete="new-password"
      placeholder={savedSecretNote ?? placeholder}
      value={secret}
      onChange={(e) => {
        setSecret(e.target.value);
        setReport(null);
      }}
    />
  );

  // The fields, in groups: Quick Connect shows them all, Guided Connect one group per step.
  const smbWhere = (
    <>
      <Field label="Server address" help={SMB_FIELD_HELP.host} htmlFor="c-host">
        <input id="c-host" ref={hostRef} className={input} placeholder="nas or 192.168.1.20" spellCheck={false} value={f.host} onChange={(e) => set("host", e.target.value)} />
      </Field>
      <Field label="Share" help={SMB_FIELD_HELP.share} htmlFor="c-share">
        <input id="c-share" className={`${input} font-mono`} placeholder="media  or  media\films" spellCheck={false} value={f.startPath} onChange={(e) => set("startPath", e.target.value)} />
      </Field>
    </>
  );
  const smbSignin = (
    <>
      <fieldset>
        <div className="mb-0.5 flex items-center gap-1">
          <legend className="text-fg-2">Sign in with</legend>
          <Tip label={SMB_FIELD_HELP.auth} side="right">
            <button type="button" aria-label="About signing in" className="text-fg-3 hover:text-fg-1">
              <Info size={11} />
            </button>
          </Tip>
        </div>
        <div className="flex gap-4">
          {(["windows", "password"] as const).map((a) => (
            <label key={a} className="flex cursor-pointer items-center gap-1.5 text-fg-1">
              <input type="radio" name="c-auth" className="accent-[var(--accent)]" checked={f.auth === a} onChange={() => set("auth", a)} />
              {a === "windows" ? "My Windows account" : "User name and password"}
            </label>
          ))}
        </div>
      </fieldset>
      {f.auth === "password" && (
        <>
          <Field label="User name" help={SMB_FIELD_HELP.username} htmlFor="c-user">
            <input id="c-user" className={input} placeholder="name  or  DOMAIN\name" spellCheck={false} autoComplete="off" value={f.username} onChange={(e) => set("username", e.target.value)} />
          </Field>
          <Field label="Password" help={SMB_FIELD_HELP.password} htmlFor="c-secret">
            {secretInput("Asked when you connect if left empty")}
          </Field>
          {rememberBox}
        </>
      )}
    </>
  );
  const smbFinish = (
    <Field label="Name" help={SMB_FIELD_HELP.name} htmlFor="c-name">
      <input id="c-name" className={input} placeholder={f.host && f.startPath ? `\\\\${f.host}\\${f.startPath.split(/[\\/]/)[0]}` : "My NAS"} value={f.name} onChange={(e) => set("name", e.target.value)} />
    </Field>
  );
  const clearWarning = (what: string, instead: string) =>
    sendsInTheClear(f) && (
      <div role="alert" className="flex gap-1.5 rounded-[3px] border border-warning/50 bg-warning/10 p-2 text-[12px] text-fg-1">
        <AlertTriangle size={14} className="mt-px shrink-0 text-warning" aria-hidden />
        <span>
          {what} Anyone on the network between this PC and the server can read your password and your files. {instead}
        </span>
      </div>
    );
  const davWhere = (
    <>
      <Field label="WebDAV address" help={DAV_FIELD_HELP.address} htmlFor="c-host">
        <input id="c-host" ref={hostRef} className={`${input} font-mono`} placeholder="https://cloud.example.com/remote.php/dav/files/USERNAME/" spellCheck={false} value={f.host} onChange={(e) => (!d.initial && parseS3Address(e.target.value) ? applyQuick(e.target.value) : set("host", e.target.value))} />
      </Field>
      {clearWarning("This address isn't encrypted.", "Use https:// if the server offers it.")}
    </>
  );
  const davSignin = (
    <>
      <Field label="User name" help={DAV_FIELD_HELP.username} htmlFor="c-user">
        <input id="c-user" className={input} spellCheck={false} autoComplete="off" value={f.username} onChange={(e) => set("username", e.target.value)} />
      </Field>
      <Field label="Password" help={DAV_FIELD_HELP.password} htmlFor="c-secret">
        {secretInput("Asked when you connect if left empty")}
      </Field>
      {rememberBox}
    </>
  );
  const davFinish = (
    <Field label="Name" help={DAV_FIELD_HELP.name} htmlFor="c-name">
      <input id="c-name" className={input} placeholder="My cloud" value={f.name} onChange={(e) => set("name", e.target.value)} />
    </Field>
  );
  const s3Where = (
    <>
      <Field label="Endpoint address" help={S3_FIELD_HELP.address} htmlFor="c-host">
        <input id="c-host" ref={hostRef} className={`${input} font-mono`} placeholder="https://s3.eu-central-1.amazonaws.com" spellCheck={false} value={f.host} onChange={(e) => set("host", e.target.value)} />
      </Field>
      {sendsInTheClear(f) && (
        <div role="alert" className="flex gap-1.5 rounded-[3px] border border-warning/50 bg-warning/10 p-2 text-[12px] text-fg-1">
          <AlertTriangle size={14} className="mt-px shrink-0 text-warning" aria-hidden />
          <span>This address isn't encrypted. Your secret key isn't sent, but anyone on the network between this PC and the server can read your files. Use https:// if the server offers it.</span>
        </div>
      )}
      <Field label="Bucket (optional)" help={S3_FIELD_HELP.bucket} htmlFor="c-start">
        <input id="c-start" className={`${input} font-mono`} placeholder="All buckets" spellCheck={false} value={f.startPath} onChange={(e) => set("startPath", e.target.value)} />
      </Field>
    </>
  );
  const s3Signin = (
    <>
      <Field label="Access key ID" help={S3_FIELD_HELP.username} htmlFor="c-user">
        <input id="c-user" className={`${input} font-mono`} spellCheck={false} autoComplete="off" value={f.username} onChange={(e) => set("username", e.target.value)} />
      </Field>
      <Field label="Secret access key" help={S3_FIELD_HELP.secret} htmlFor="c-secret">
        {secretInput("Asked when you connect if left empty")}
      </Field>
      {rememberBox}
    </>
  );
  const s3Finish = (
    <Field label="Name" help={S3_FIELD_HELP.name} htmlFor="c-name">
      <input id="c-name" className={input} placeholder={f.startPath.trim() || "My storage"} value={f.name} onChange={(e) => set("name", e.target.value)} />
    </Field>
  );
  const driveFields = (
    <>
      <Field label="Name" help={CLOUD_FIELD_HELP.name} htmlFor="c-name">
        <input id="c-name" ref={hostRef} className={input} placeholder={drive?.label} value={f.name} onChange={(e) => set("name", e.target.value)} />
      </Field>
      <Field label="Start folder" help={CLOUD_FIELD_HELP.startPath} htmlFor="c-start">
        <input id="c-start" className={`${input} font-mono`} placeholder="Top folder" spellCheck={false} value={f.startPath} onChange={(e) => set("startPath", e.target.value)} />
      </Field>
      {rememberBox}
    </>
  );
  const sftpWhere = (
    <div className="grid grid-cols-[1fr_88px] gap-2">
      <Field label="Server address" help={FIELD_HELP.host} htmlFor="c-host">
        <input id="c-host" ref={hostRef} className={input} placeholder="files.example.com" spellCheck={false} value={f.host} onChange={(e) => set("host", e.target.value)} />
      </Field>
      <Field label="Port" help={FIELD_HELP.port} htmlFor="c-port">
        <input id="c-port" className={input} inputMode="numeric" aria-invalid={!!portError} value={f.port} onChange={(e) => set("port", e.target.value)} />
      </Field>
    </div>
  );
  const ftpWhere = (
    <>
      <div className="grid grid-cols-[1fr_88px] gap-2">
        <Field label="Server address" help={FTP_FIELD_HELP.host} htmlFor="c-host">
          <input id="c-host" ref={hostRef} className={input} placeholder="ftp.example.com" spellCheck={false} value={f.host} onChange={(e) => set("host", e.target.value)} />
        </Field>
        <Field label="Port" help={FTP_FIELD_HELP.port} htmlFor="c-port">
          <input id="c-port" className={input} inputMode="numeric" aria-invalid={!!portError} value={f.port} onChange={(e) => set("port", e.target.value)} />
        </Field>
      </div>
      <fieldset>
        <div className="mb-0.5 flex items-center gap-1">
          <legend className="text-fg-2">Encryption</legend>
          <Tip label={FTP_FIELD_HELP.encryption} side="right">
            <button type="button" aria-label="About encryption" className="text-fg-3 hover:text-fg-1">
              <Info size={11} />
            </button>
          </Tip>
        </div>
        <div className="flex gap-4">
          {(["ftps", "ftp"] as const).map((p) => (
            <label key={p} className="flex cursor-pointer items-center gap-1.5 text-fg-1">
              <input type="radio" name="c-enc" className="accent-[var(--accent)]" checked={f.protocol === p} onChange={() => set("protocol", p)} />
              {p === "ftps" ? "Encrypted (FTPS)" : "Not encrypted (FTP)"}
            </label>
          ))}
        </div>
      </fieldset>
      {clearWarning("This connection won't be encrypted.", "Use it only if the server offers nothing else.")}
    </>
  );
  const ftpSignin = (
    <>
      <Field label="User name" help={FTP_FIELD_HELP.username} htmlFor="c-user">
        <input id="c-user" className={input} spellCheck={false} autoComplete="off" value={f.username} onChange={(e) => set("username", e.target.value)} />
      </Field>
      <Field label="Password" help={FIELD_HELP.password} htmlFor="c-secret">
        {secretInput("Asked when you connect if left empty")}
      </Field>
      {rememberBox}
    </>
  );
  const sftpSignin = (
    <>
      <Field label="User name" help={FIELD_HELP.username} htmlFor="c-user">
        <input id="c-user" className={input} spellCheck={false} autoComplete="off" value={f.username} onChange={(e) => set("username", e.target.value)} />
      </Field>
      <fieldset>
        <div className="mb-0.5 flex items-center gap-1">
          <legend className="text-fg-2">Sign in with</legend>
          <Tip label={FIELD_HELP.auth} side="right">
            <button type="button" aria-label="About signing in" className="text-fg-3 hover:text-fg-1">
              <Info size={11} />
            </button>
          </Tip>
        </div>
        <div className="flex gap-4">
          {(["password", "private_key", "agent"] as const).map((a) => (
            <label key={a} className="flex cursor-pointer items-center gap-1.5 text-fg-1">
              <input type="radio" name="c-auth" className="accent-[var(--accent)]" checked={f.auth === a} onChange={() => set("auth", a)} />
              {a === "password" ? "Password" : a === "private_key" ? "Private key file" : "SSH agent"}
            </label>
          ))}
        </div>
      </fieldset>
      {f.auth === "private_key" && (
        <Field label="Private key file" help={FIELD_HELP.keyPath} htmlFor="c-key">
          <input id="c-key" className={`${input} font-mono`} placeholder="C:\Users\you\.ssh\id_ed25519" spellCheck={false} value={f.keyPath} onChange={(e) => set("keyPath", e.target.value)} />
        </Field>
      )}
      {f.auth === "agent" ? (
        <p className="text-[11.5px] text-fg-3">
          The SSH agent signs in with the keys loaded in it (Windows' OpenSSH Authentication Agent, or Pageant). NEXUS stores no key or password for this connection.
        </p>
      ) : (
        <>
          <Field label={f.auth === "password" ? "Password" : "Key passphrase (if any)"} help={f.auth === "password" ? FIELD_HELP.password : FIELD_HELP.passphrase} htmlFor="c-secret">
            {secretInput(f.auth === "password" ? "Asked when you connect if left empty" : "")}
          </Field>
          {rememberBox}
        </>
      )}
    </>
  );
  const sftpFinish = (
    <div className="grid grid-cols-2 gap-2">
      <Field label="Name" help={FIELD_HELP.name} htmlFor="c-name">
        <input id="c-name" className={input} placeholder={f.username && f.host ? `${f.username}@${f.host}` : "My server"} value={f.name} onChange={(e) => set("name", e.target.value)} />
      </Field>
      <Field label="Start folder" help={FIELD_HELP.startPath} htmlFor="c-start">
        <input id="c-start" className={`${input} font-mono`} placeholder="Home folder" spellCheck={false} value={f.startPath} onChange={(e) => set("startPath", e.target.value)} />
      </Field>
    </div>
  );

  const guidedOn = mode === "guided" && !d.initial;
  const steps = stepsFor(f.protocol, goal);
  const stepIndex = steps.indexOf(step);
  const problem = stepProblem(step, f, goal, cloud);
  const chooseGoal = (g: Goal) => {
    setGoal(g);
    const p = planFor(g, cloud).protocol;
    if (p && p !== f.protocol) setProtocol(p);
  };
  const statusLine = (
    <>
      {portError && f.port !== "" && !guidedOn && <div className="text-[11.5px] text-danger">{portError}</div>}
      {error && <ErrorBox error={error} />}
      {busy === "test" && (
        <div className="flex items-center gap-1.5 text-fg-2" role="status">
          <Loader2 size={13} className="animate-spin" aria-hidden /> Testing — this can take up to 20 seconds if the server doesn't answer…
        </div>
      )}
      {report && busy !== "test" && <TestResult report={report} onTrust={trustFromTest} />}
    </>
  );

  const guided = (
    <>
      <ol aria-label="Steps" className="flex gap-1 text-[11px]">
        {steps.map((s, i) => (
          <li key={s} aria-current={s === step ? "step" : undefined} className={`flex-1 border-b-2 pb-0.5 ${i < stepIndex ? "border-accent text-fg-2" : s === step ? "border-accent font-semibold text-fg-1" : "border-line text-fg-3"}`}>
            {i + 1}. {STEP_LABEL[s]}
          </li>
        ))}
      </ol>
      {step === "goal" && (
        <>
          <h3 className="text-[13px] font-semibold text-fg-1">What are you trying to connect?</h3>
          <Choices role="radiogroup" aria-label="What are you trying to connect?" className="grid grid-cols-2 gap-1.5">
            {GOALS.map((g) => (
              <button
                key={g.id}
                type="button"
                role="radio"
                aria-checked={goal === g.id}
                className={`rounded-[3px] border px-2 py-1.5 text-left ${goal === g.id ? "border-accent bg-accent-soft" : "border-line-strong hover:bg-bg-3"}`}
                onClick={() => chooseGoal(g.id)}
              >
                <span className="block text-[12.5px] font-medium text-fg-1">{g.title}</span>
                <span className="block text-[11px] text-fg-3">{g.sub}</span>
              </button>
            ))}
          </Choices>
          {goal && (
            <div className="space-y-1 rounded-[3px] border border-line bg-bg-0 p-2 text-[12px] text-fg-2" role="status">
              {planFor(goal, cloud).intro.map((t, i) => (
                <p key={i}>{t}</p>
              ))}
            </div>
          )}
        </>
      )}
      {step === "where" && (
        <>
          <h3 className="text-[13px] font-semibold text-fg-1">{smb ? "Where is the shared folder?" : dav ? "What is the WebDAV address?" : s3 ? "Where is the storage?" : "Where is the server?"}</h3>
          <p className="text-[12px] text-fg-2">
            {smb
              ? "If you can open the folder in File Explorer, its address bar shows it as \\\\server\\share: the part after the first two backslashes is the server, the next part is the share. You can also paste that whole address here:"
              : dav
              ? "Paste the whole WebDAV address. It is not the address of the website: it usually has a longer path after the server's name."
              : s3
              ? "Enter the endpoint address from your provider's website. The help on the right shows what it looks like for Amazon, Cloudflare and Backblaze."
              : `Your server's administrator or host gives you its address, often in a welcome email or the hosting control panel. Paste a full address like ${ftp ? "ftp://user@server" : "user@server:22"} here to fill everything in:`}
          </p>
          {!dav && !s3 && <input aria-label="Paste an address" className={`${input} font-mono`} placeholder={smb ? "\\\\server\\share" : ftp ? "ftp://user@server" : "user@server:22"} value={quick} spellCheck={false} onChange={(e) => applyQuick(e.target.value)} />}
          {smb ? smbWhere : dav ? davWhere : s3 ? s3Where : ftp ? ftpWhere : sftpWhere}
        </>
      )}
      {step === "signin" && (
        <>
          <h3 className="text-[13px] font-semibold text-fg-1">How do you sign in?</h3>
          <p className="text-[12px] text-fg-2">
            {smb
              ? "Shares on your own network often accept your Windows account. A NAS usually needs an account created on the NAS itself."
              : dav
              ? "Use your account on this server. Nextcloud recommends an app password for programs like NEXUS; the help on the right shows where to create one."
              : s3
              ? "S3 uses an access key instead of a user name and password. It has two parts, which your provider shows when you create it. Make one just for NEXUS."
              : "Use the account on the server, which may differ from your email or your hosting account login. If you don't know your password or were given a key file instead, ask whoever runs the server."}
          </p>
          {smb ? smbSignin : dav ? davSignin : s3 ? s3Signin : ftp ? ftpSignin : sftpSignin}
        </>
      )}
      {step === "finish" && (
        <>
          <h3 className="text-[13px] font-semibold text-fg-1">Check and save</h3>
          <p className="text-[12px] text-fg-2">
            {drive ? (
              `When you connect, NEXUS opens ${drive.company}'s sign-in page in your browser.`
            ) : (
              <>
                Connecting to <span className="font-mono text-fg-1">{smb ? `\\\\${f.host}\\${f.startPath}` : dav || s3 ? `${f.host.trim()} as ${f.username}` : `${f.username}@${f.host}${f.port !== (ftp ? "21" : "22") ? `:${f.port}` : ""}`}</span>. Use Test connection to check everything before saving; nothing is saved until you choose Save.
              </>
            )}
          </p>
          {drive ? driveFields : smb ? smbFinish : dav ? davFinish : s3 ? s3Finish : sftpFinish}
        </>
      )}
      {problem && step !== "goal" && <div className="text-[11.5px] text-fg-3">{problem}</div>}
    </>
  );

  return (
    <DialogFrame
      title={d.initial ? `Edit ${d.initial.name}` : guidedOn ? "New connection" : smb ? "New SMB connection" : dav ? "New WebDAV connection" : s3 ? "New S3 connection" : drive ? `New ${drive.label} connection` : ftp ? "New FTP connection" : "New SFTP connection"}
      onClose={close}
      width={showHelp ? 860 : 520}
    >
      <div className="flex gap-4">
        <form
          className="min-w-0 flex-1 space-y-2.5"
          onSubmit={(e) => {
            e.preventDefault();
            if (guidedOn && step !== "finish") {
              if (!problem) setStep(steps[stepIndex + 1]!);
              return;
            }
            if (ready && !busy) save(true);
          }}
        >
          {!d.initial && (
            <Choices className="flex items-center justify-end gap-1 text-[11.5px]" role="radiogroup" aria-label="Setup mode">
              {(
                [
                  ["guided", "Guided"],
                  ["quick", "Quick"],
                ] as const
              ).map(([m, label]) => (
                <button key={m} type="button" role="radio" aria-checked={mode === m} className={`rounded-[2px] px-2 py-0.5 ${mode === m ? "bg-accent-soft text-fg-1" : "text-fg-3 hover:bg-bg-3"}`} onClick={() => changeMode(m)}>
                  {label}
                </button>
              ))}
            </Choices>
          )}
          {guidedOn ? guided : (
            <>
              {!d.initial && (
                <Choices role="radiogroup" aria-label="Connection type" className={`${cloud.length ? "grid grid-cols-4" : "flex"} rounded-[3px] border border-line-strong p-0.5`}>
                  {(
                    [
                      ["sftp", "SFTP", "Linux servers, web hosts"],
                      ["smb", "SMB", "Windows shares and NAS"],
                      ["webdav", "WebDAV", "Nextcloud and web storage"],
                      ["ftps", "FTP", "Older servers and web hosts"],
                      ["s3", "S3", "Amazon, R2, B2 and others"],
                      ["onedrive", CLOUDS.onedrive.label, CLOUDS.onedrive.accounts],
                      ["dropbox", CLOUDS.dropbox.label, CLOUDS.dropbox.accounts],
                      ["google_drive", CLOUDS.google_drive.label, CLOUDS.google_drive.accounts],
                    ] as const
                  )
                    .filter(([p]) => !cloudOf(p) || cloud.includes(p))
                    .map(([p, label, sub]) => (
                    <button
                      key={p}
                      type="button"
                      role="radio"
                      aria-checked={f.protocol === p || (ftp && p === "ftps")}
                      className={`flex-1 rounded-[2px] px-2 py-1 text-left ${f.protocol === p || (ftp && p === "ftps") ? "bg-accent-soft text-fg-1" : "text-fg-2 hover:bg-bg-3"}`}
                      onClick={() => !(ftp && p === "ftps") && setProtocol(p)}
                    >
                      <span className="block text-[12.5px] font-medium">{label}</span>
                      <span className="block text-[11px] text-fg-3">{sub}</span>
                    </button>
                  ))}
                </Choices>
              )}
              {!d.initial && !dav && !s3 && !drive && (
                <Field label="Quick connect" help={smb ? SMB_FIELD_HELP.quick : ftp ? FTP_FIELD_HELP.quick : FIELD_HELP.quick} htmlFor="c-quick">
                  <input
                    id="c-quick"
                    className={`${input} font-mono`}
                    placeholder={smb ? "\\\\server\\share" : ftp ? "ftp://user@server/folder" : "user@server:22  or  \\\\server\\share"}
                    value={quick}
                    spellCheck={false}
                    onChange={(e) => applyQuick(e.target.value)}
                  />
                </Field>
              )}
              {drive ? (
                driveFields
              ) : smb ? (
                <>
                  {smbWhere}
                  {smbSignin}
                  {smbFinish}
                </>
              ) : dav ? (
                <>
                  {davWhere}
                  {davSignin}
                  {davFinish}
                </>
              ) : s3 ? (
                <>
                  {s3Where}
                  {s3Signin}
                  {s3Finish}
                </>
              ) : ftp ? (
                <>
                  {ftpWhere}
                  {ftpSignin}
                  {sftpFinish}
                </>
              ) : (
                <>
                  {sftpWhere}
                  {sftpSignin}
                  {sftpFinish}
                </>
              )}
            </>
          )}

          {(!guidedOn || step === "finish") && statusLine}

          <div className="flex items-center gap-2 pt-1">
            <button type="button" className={`${btn.secondary} flex items-center gap-1`} onClick={() => setShowHelp((v) => !v)} aria-expanded={showHelp}>
              <CircleHelp size={12} aria-hidden /> {showHelp ? "Hide help" : "Help"}
            </button>
            {!drive && (!guidedOn || step === "finish") && (
              <button type="button" className={btn.secondary} disabled={!ready || !!busy} onClick={test}>
                Test connection
              </button>
            )}
            <div className="flex-1" />
            {guidedOn && stepIndex > 0 && (
              <button type="button" className={btn.secondary} onClick={() => setStep(steps[stepIndex - 1]!)}>
                Back
              </button>
            )}
            {(!guidedOn || stepIndex === 0) && (
              <button type="button" className={btn.secondary} onClick={close}>
                Cancel
              </button>
            )}
            {guidedOn && step !== "finish" ? (
              <button type="submit" className={btn.primary} disabled={!!problem} title={problem ?? undefined}>
                Next
              </button>
            ) : (
              <>
                <button type="button" className={btn.secondary} disabled={!ready || !!busy} onClick={() => save(false)}>
                  Save
                </button>
                <button type="submit" className={btn.primary} disabled={!ready || !!busy}>
                  Save and connect
                </button>
              </>
            )}
          </div>
        </form>
        {showHelp && (
          <aside aria-label="Connection help" className="w-[300px] shrink-0 space-y-3 overflow-y-auto border-l border-line pl-4 text-[12px] leading-snug" style={{ maxHeight: 520 }}>
            {helpSections.map((s) => (
              <section key={s.title}>
                <h3 className="mb-1 font-semibold text-fg-1">{s.title}</h3>
                {s.body.map((b, i) => (
                  <p key={i} className="mb-1 text-fg-2">
                    <Rich text={b} />
                  </p>
                ))}
              </section>
            ))}
          </aside>
        )}
      </div>
    </DialogFrame>
  );
}

function HostKeyDialog({ d, close }: { d: Extract<ConnectionDialog, { kind: "host_key" }>; close: () => void }) {
  const answer = (a: "trust" | "cancel") => {
    d.resolve(a);
    close();
  };
  return (
    <DialogFrame title="Check the server's identity" onClose={() => answer("cancel")} width={500}>
      <div className="flex gap-2">
        <ShieldCheck size={18} className="mt-px shrink-0 text-accent-text" aria-hidden />
        <div className="space-y-2 text-fg-1">
          <p>
            This is the first time NEXUS has connected to <span className="font-mono">{d.key.host}:{d.key.port}</span> ({d.connectionName}). Before
            trusting it, make sure it really is your server and not an impostor.
          </p>
          <div className="rounded-[3px] border border-line bg-bg-0 p-2">
            <div className="text-[11px] text-fg-3">{d.key.algorithm} key fingerprint</div>
            <div className="select-all break-all font-mono text-[12.5px] text-fg-1">{d.key.fingerprint}</div>
          </div>
          <p className="text-[12px] text-fg-2">
            Compare it with the fingerprint from the server's administrator, or run this on the server:
            <code className="mt-1 block select-all rounded-[2px] bg-bg-0 px-1.5 py-1 font-mono text-[11.5px] text-fg-1">ssh-keygen -l -f {hostKeyFileFor(d.key.algorithm)}</code>
          </p>
          <p className="text-[12px] text-fg-2">If you trust it, NEXUS remembers this key and will refuse to connect if the server ever presents a different one.</p>
        </div>
      </div>
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" className={btn.secondary} onClick={() => answer("cancel")} autoFocus>
          Cancel
        </button>
        <button type="button" className={btn.primary} onClick={() => answer("trust")}>
          Trust this server
        </button>
      </div>
    </DialogFrame>
  );
}

function ChangedKeyDialog({ d, close }: { d: Extract<ConnectionDialog, { kind: "host_key_changed" }>; close: () => void }) {
  const answer = (a: "forget" | "cancel") => {
    d.resolve(a);
    close();
  };
  return (
    <DialogFrame title="The server's identity has changed" onClose={() => answer("cancel")} width={520}>
      <div className="flex gap-2">
        <ShieldAlert size={18} className="mt-px shrink-0 text-danger" aria-hidden />
        <div className="space-y-2 text-fg-1">
          <p>
            <span className="font-mono">{d.key.host}:{d.key.port}</span> ({d.connectionName}) presented a different key from the one NEXUS saved. NEXUS did{" "}
            <strong>not</strong> connect.
          </p>
          <p className="text-[12px] text-fg-2">
            This happens when a server is reinstalled or its keys are replaced — but it is also exactly what an attacker intercepting the connection would look
            like. Ask the server's administrator whether the key was changed, and compare fingerprints, before going on.
          </p>
          <div className="space-y-1 rounded-[3px] border border-line bg-bg-0 p-2 font-mono text-[11.5px]">
            <div>
              <span className="text-fg-3">Saved: </span>
              <span className="break-all text-fg-2">{d.key.previousFingerprint ?? "unknown"}</span>
            </div>
            <div>
              <span className="text-fg-3">Now: </span>
              <span className="select-all break-all text-fg-1">
                {d.key.algorithm} {d.key.fingerprint}
              </span>
            </div>
          </div>
        </div>
      </div>
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" className={btn.danger} onClick={() => answer("forget")}>
          Forget saved key…
        </button>
        <button type="button" className={btn.primary} onClick={() => answer("cancel")} autoFocus>
          Don't connect
        </button>
      </div>
    </DialogFrame>
  );
}

function SecretDialog({ d, close }: { d: Extract<ConnectionDialog, { kind: "secret" }>; close: () => void }) {
  const [value, setValue] = useState("");
  const [remember, setRemember] = useState(false);
  const ref = useRef<HTMLInputElement>(null);
  useEffect(() => ref.current?.focus(), []);
  const answer = (a: { secret: string; remember: boolean } | null) => {
    d.resolve(a);
    close();
  };
  const what = d.what === "passphrase" ? "key passphrase" : d.what;
  return (
    <DialogFrame title={`Sign in to ${d.connectionName}`} onClose={() => answer(null)} width={400}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (value) answer({ secret: value, remember });
        }}
      >
        <div className="mb-2 flex items-start gap-2">
          <KeyRound size={15} className="mt-px shrink-0 text-fg-2" aria-hidden />
          <p className="text-fg-1">
            {d.what !== "passphrase" ? (
              <>
                Enter the {d.what} for <span className="font-mono">{d.username}</span>.
              </>
            ) : (
              "The private key file is protected. Enter its passphrase."
            )}
          </p>
        </div>
        {d.rejected && (
          <div role="alert" className="mb-2 text-[12px] text-danger">
            That {what} was not accepted. Check it and try again — it is case-sensitive.
          </div>
        )}
        <input ref={ref} type="password" aria-label={what} className={input} autoComplete="current-password" value={value} onChange={(e) => setValue(e.target.value)} />
        {d.canRemember && (
          <label className="mt-2 flex cursor-pointer items-center gap-1.5 text-fg-1">
            <input type="checkbox" className="accent-[var(--accent)]" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
            Remember in Windows Credential Manager
          </label>
        )}
        <div className="mt-4 flex justify-end gap-2">
          <button type="button" className={btn.secondary} onClick={() => answer(null)}>
            Cancel
          </button>
          <button type="submit" className={btn.primary} disabled={!value}>
            Connect
          </button>
        </div>
      </form>
    </DialogFrame>
  );
}

/** Sign in on the provider's page in the user's browser. It opens only when they ask for it. */
function BrowserSignInDialog({ d, close }: { d: Extract<ConnectionDialog, { kind: "browser" }>; close: () => void }) {
  const company = cloudOf(d.protocol)?.company ?? "The provider";
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState<NexusError | null>(null);
  const cancelled = useRef(false);
  const cancel = () => {
    cancelled.current = true;
    if (waiting) api.connectionSignInCancel(d.id).catch(() => {});
    d.resolve(null);
    close();
  };
  const start = async () => {
    setWaiting(true);
    setError(null);
    try {
      const out = await api.connectionSignIn(d.id);
      if (cancelled.current) return;
      if (out.status === "connected") {
        d.resolve(out);
        close();
        return;
      }
      setError({ kind: "authentication_failed", message: `${company} didn't accept the new sign-in. Try again.` } as NexusError);
    } catch (e) {
      if (!cancelled.current) setError(e as NexusError);
    }
    setWaiting(false);
  };
  return (
    <DialogFrame title={`Sign in to ${d.connectionName}`} onClose={cancel} width={420}>
      <div className="space-y-2.5 text-fg-1">
        {d.rejected && !waiting && !error && <p>{company} no longer accepts the saved sign-in. This happens after a password change, for example, or when NEXUS was disconnected from the account.</p>}
        <p>
          {waiting
            ? `Finish signing in on ${company}'s page in your browser, then come back here.`
            : `NEXUS opens ${company}'s sign-in page in your browser. You type your password there, not here.`}
        </p>
        {waiting && (
          <div className="flex items-center gap-1.5 text-fg-2" role="status">
            <Loader2 size={13} className="animate-spin" aria-hidden /> Waiting for the browser…
          </div>
        )}
        {error && <ErrorBox error={error} />}
      </div>
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" className={btn.secondary} onClick={cancel}>
          Cancel
        </button>
        <button type="button" className={`${btn.primary} flex items-center gap-1`} disabled={waiting} onClick={start} autoFocus>
          <ExternalLink size={12} aria-hidden /> {error ? "Try again" : "Open sign-in page"}
        </button>
      </div>
    </DialogFrame>
  );
}

export function ConnectionDialogs() {
  const stack = useConnectionDialogs((s) => s.stack);
  const pop = useConnectionDialogs((s) => s.pop);
  return (
    <>
      {stack.map((d, i) => {
        const close = () => pop(d);
        const key = `${d.kind}-${i}`;
        switch (d.kind) {
          case "editor":
            return <EditorDialog key={key} d={d} close={close} />;
          case "host_key":
            return <HostKeyDialog key={key} d={d} close={close} />;
          case "host_key_changed":
            return <ChangedKeyDialog key={key} d={d} close={close} />;
          case "browser":
            return <BrowserSignInDialog key={key} d={d} close={close} />;
          case "secret":
            return <SecretDialog key={key} d={d} close={close} />;
        }
      })}
    </>
  );
}
