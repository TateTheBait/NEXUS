import { ChevronRight, Lightbulb } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { shuffledOrder, TIPS } from "./tips";

const ROTATE_MS = 10_000;

/** One tip at a time, changing every few seconds in a random order. Pauses while the
 *  pointer or keyboard focus is on it, so a tip being read never disappears. */
export function TipsBar() {
  const [{ order, pos }, setRound] = useState(() => ({ order: shuffledOrder(TIPS.length), pos: 0 }));
  const [paused, setPaused] = useState(false);
  const [shown, setShown] = useState(true);
  const fade = useRef<number | undefined>(undefined);
  const tip = TIPS[order[pos] ?? 0];

  const advance = () => {
    setShown(false);
    window.clearTimeout(fade.current);
    fade.current = window.setTimeout(() => {
      // After the last tip, a new random round that doesn't repeat the tip just shown.
      setRound((r) => (r.pos + 1 < r.order.length ? { ...r, pos: r.pos + 1 } : { order: shuffledOrder(TIPS.length, r.order[r.pos]), pos: 0 }));
      setShown(true);
    }, 150);
  };

  useEffect(() => {
    if (paused) return;
    const t = window.setInterval(() => {
      if (!document.hidden) advance();
    }, ROTATE_MS);
    return () => window.clearInterval(t);
    // advance only uses state setters, so the first one stays valid.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [paused]);
  useEffect(() => () => window.clearTimeout(fade.current), []);

  if (!tip) return null;
  return (
    <div
      role="note"
      aria-label="Tip"
      className="group sticky -bottom-2 mt-auto flex items-start bg-bg-1 gap-1.5 border-t border-line px-3 pb-2 pt-2 text-[10.5px] leading-snug text-fg-3"
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      onFocus={() => setPaused(true)}
      onBlur={() => setPaused(false)}
    >
      <Lightbulb size={11} className="mt-px shrink-0 text-accent" aria-hidden />
      <p className={`min-h-[3.9em] flex-1 motion-safe:transition-opacity motion-safe:duration-150 ${shown ? "opacity-100" : "opacity-0"}`}>{tip}</p>
      <button
        type="button"
        aria-label="Next tip"
        title="Next tip"
        onClick={advance}
        className="-mr-1 grid h-5 w-5 shrink-0 place-items-center rounded-[3px] text-fg-3 opacity-60 hover:bg-bg-3 hover:text-fg-1 hover:opacity-100 focus-visible:opacity-100 group-hover:opacity-100"
      >
        <ChevronRight size={12} aria-hidden />
      </button>
    </div>
  );
}
