// Questions a server asks while signing in (one-time codes, "Verification code:", …).
// The answers go straight back to the waiting sign-in; they are never stored.
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { btn, DialogFrame } from "../../components/DialogHost";
import { api } from "../../lib/ipc";
import { toastError } from "../../stores/ui";

interface PromptRequest {
  requestId: number;
  connectionId: number;
  connectionName: string;
  name: string;
  instructions: string;
  prompts: { text: string; echo: boolean }[];
}

export function AuthPromptHost() {
  const [queue, setQueue] = useState<PromptRequest[]>([]);
  const [answers, setAnswers] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const un = listen<PromptRequest>("connections://prompt", (e) => setQueue((q) => [...q, e.payload]));
    return () => void un.then((f) => f());
  }, []);

  const cur = queue[0];
  useEffect(() => setAnswers(cur ? cur.prompts.map(() => "") : []), [cur?.requestId]);
  if (!cur) return null;

  const done = async (send: boolean) => {
    setBusy(true);
    try {
      await api.connectionPromptAnswer(cur.requestId, send ? answers : null);
    } catch (e) {
      toastError(e, "Couldn't send the answer");
    } finally {
      setAnswers([]);
      setBusy(false);
      setQueue((q) => q.slice(1));
    }
  };
  const title = cur.name.trim() || `Sign in to ${cur.connectionName}`;

  return (
    <DialogFrame title={title} onClose={() => done(false)}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          done(true);
        }}
      >
        <p className="mb-2 text-fg-2">
          <span className="text-fg-1">{cur.connectionName}</span> asks for more before signing in{cur.prompts.length > 1 ? ":" : "."}
        </p>
        {cur.instructions.trim() && <p className="mb-2 whitespace-pre-wrap rounded-[3px] bg-bg-1 p-2 text-[11.5px] text-fg-2">{cur.instructions.trim()}</p>}
        {cur.prompts.map((p, i) => (
          <label key={i} className="mb-2 block">
            <span className="mb-1 block text-fg-2">{p.text.trim().replace(/:$/, "") || "Answer"}</span>
            <input
              autoFocus={i === 0}
              type={p.echo ? "text" : "password"}
              autoComplete={p.echo ? "off" : "one-time-code"}
              spellCheck={false}
              className="w-full rounded-[3px] border border-field bg-bg-0 px-2 py-1 font-mono text-fg-1 focus:border-accent focus:outline-none"
              value={answers[i] ?? ""}
              onChange={(e) => setAnswers((a) => a.map((v, k) => (k === i ? e.target.value : v)))}
            />
          </label>
        ))}
        <p className="mb-3 text-[11px] text-fg-3">The server is waiting; it may give up after about two minutes. NEXUS sends this only to the server and doesn't save it.</p>
        <div className="flex justify-end gap-2">
          <button type="button" className={btn.secondary} onClick={() => done(false)} disabled={busy}>
            Cancel sign-in
          </button>
          <button type="submit" className={btn.primary} disabled={busy || answers.some((a) => !a)}>
            Continue
          </button>
        </div>
      </form>
    </DialogFrame>
  );
}
