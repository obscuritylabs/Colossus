import type { UnlistenFn } from "@tauri-apps/api/event";

/** Track optional listeners independently. A failed subscription must not
 * strand its siblings, even when the window closes before registration. */
export function optionalNativeListeners(
  ...registrations: Promise<UnlistenFn>[]
) {
  const listeners = registrations.map((registration) =>
    registration.catch(() => null),
  );
  return () => {
    for (const listener of listeners.splice(0)) {
      void listener
        .then((stop) => stop?.())
        .catch(() => {
          // The native bridge can already be gone during window teardown.
        });
    }
  };
}
