import { useEffect, useRef, useState } from "react";
import { featureError, getPetContext, petAction } from "../desktop-extras";
import type { PetContext, PetStatus } from "../desktop-extras";
import "./desktop-extras.css";

const THOUGHTS: Record<PetStatus, string> = {
  idle: "Ready to build",
  working: "On it…",
  attention: "Your input is needed",
  complete: "Work complete",
};
export function MiniHackerArt({ status }: { status: PetStatus }) {
  return (
    <svg
      viewBox="0 0 128 110"
      aria-hidden="true"
      className="hacker-art"
      shapeRendering="crispEdges"
    >
      <path className="pet-hood" d="M28 68V30h8V18h12v-8h32v8h12v12h8v38z" />
      <path className="pet-face" d="M40 32h48v34H40z" />
      <g className="pet-eyes">
        <path d="M48 44h10v6H48zm22 0h10v6H70z" />
      </g>
      {status === "attention" ? (
        <path className="pet-mouth" d="M61 53h6v9h-6z" />
      ) : status === "complete" ? (
        <path className="pet-mouth" d="M54 54h4v4h12v-4h4v8H54z" />
      ) : (
        <path className="pet-mouth" d="M56 56h16v4H56z" />
      )}
      <g className="pet-hands">
        <path d="M22 70h18v12H22z" />
        <path d="M88 70h18v12H88z" />
      </g>
      <path className="pet-laptop" d="M32 64h64v32H32zm-10 32h84v7H22z" />
      <path className="pet-screen" d="M38 70h52v20H38z" />
      <g className="pet-prompt">
        <path d="m45 74 6 5-6 5h5l6-5-6-5z" />
        <path className="pet-cursor" d="M59 83h16v3H59z" />
      </g>
      {status === "complete" && (
        <path
          className="pet-status-icon"
          d="m94 15 7 7 13-15 5 5-18 19-12-11z"
        />
      )}
      {status === "attention" && (
        <path className="pet-status-icon" d="M100 6h8v17h-8zm0 23h8v8h-8z" />
      )}
    </svg>
  );
}
export default function MiniHackerPet() {
  const [context, setContext] = useState<PetContext>({
    status: "idle",
    motion: false,
    size: "small",
  });
  const [error, setError] = useState("");
  const [contextError, setContextError] = useState("");
  const actionEpoch = useRef(0);
  useEffect(() => {
    document.documentElement.classList.add("pet-surface");
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // Poll only the narrow native context. Generic Tauri event authority would
    // also expose other windows' events. Schedule after settlement so at most
    // one context request is in flight, including when native code is slow.
    const load = async () => {
      try {
        const value = await getPetContext();
        if (live) {
          setContext(value);
          setContextError("");
        }
      } catch (failure) {
        if (live) setContextError(featureError(failure));
      } finally {
        if (live) timer = setTimeout(() => void load(), 1000);
      }
    };
    void load();
    return () => {
      live = false;
      actionEpoch.current += 1;
      clearTimeout(timer);
      document.documentElement.classList.remove("pet-surface");
    };
  }, []);
  async function runAction(action: "drag" | "open" | "hide") {
    const epoch = ++actionEpoch.current;
    setError("");
    try {
      await petAction(action);
    } catch (failure) {
      if (actionEpoch.current === epoch) setError(featureError(failure));
    }
  }
  async function savePosition() {
    const epoch = actionEpoch.current;
    try {
      await petAction("save_position");
    } catch (failure) {
      if (actionEpoch.current === epoch)
        setError((current) => current || featureError(failure));
    }
  }
  const visibleError = error || contextError;
  return (
    <main
      className={`developer-pet pet-${context.status} pet-size-${context.size} ${context.motion ? "pet-motion" : ""} ${visibleError ? "pet-has-error" : ""}`}
      aria-label="Colossus developer companion"
    >
      {!visibleError && (
        <span className="pet-thought" role="status">
          {THOUGHTS[context.status]}
        </span>
      )}
      <div
        className="pet-character"
        onPointerDown={(event) => {
          if (event.button !== 0 || !event.isPrimary) return;
          event.preventDefault();
          void runAction("drag");
        }}
        onPointerUp={() => void savePosition()}
      >
        <MiniHackerArt status={context.status} />
      </div>
      {visibleError && (
        <span className="pet-error" role="alert" tabIndex={0}>
          {visibleError}
        </span>
      )}
      <div className="pet-controls">
        <button
          type="button"
          aria-label="Open Colossus"
          title="Open Colossus"
          onClick={() => void runAction("open")}
        >
          Open
        </button>
        <button
          type="button"
          aria-label="Hide companion"
          title="Hide companion"
          onClick={() => void runAction("hide")}
        >
          Hide
        </button>
      </div>
    </main>
  );
}
