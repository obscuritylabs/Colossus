import { Button } from "@colossus/ui";
import type {
  CertificateAction,
  ManagedView,
  SettingsAction,
} from "../src/settings.js";

export function Certificates({
  library,
  busy,
  post,
}: {
  library: ManagedView;
  busy: boolean;
  post: (action: SettingsAction) => void;
}) {
  const request = (action: CertificateAction) =>
    post({ type: "certificates", revision: library.revision, action });
  return (
    <>
      <p className="section-description">
        These settings apply to model discovery and Managed Local in every
        workspace on this VS Code host. The current agent restarts after
        changes. Restart agents in other windows to apply them there.
      </p>
      <div className="settings-card">
        {(["ca", "client"] as const).map((kind) => {
          const ca = kind === "ca";
          const value = library.certificates?.[kind];
          const unavailable = library.certificates?.unavailable?.includes(kind);
          const configured = value || unavailable;
          return (
            <div
              key={kind}
              className="setting-row"
              data-search={
                ca
                  ? "trust root CA certificate bundle PEM HTTPS SSL TLS"
                  : "client certificate identity PEM private key mutual TLS mTLS"
              }
            >
              <div>
                <strong>
                  {ca ? "Trusted certificates" : "Client certificate"}
                </strong>
                <span className="setting-value">
                  {" "}
                  ·{" "}
                  {unavailable
                    ? "Unavailable"
                    : value
                      ? ca
                        ? value.count + " imported"
                        : "Imported"
                      : ca
                        ? "Default trust"
                        : "None"}
                </span>
                <p>
                  {ca
                    ? "Add trusted certificate authorities for private services. Choose a PEM bundle of up to 4 MiB."
                    : "Choose a PEM certificate chain and its matching unencrypted private key for mutual TLS. VS Code keeps the pair in SecretStorage."}
                </p>
                {unavailable && (
                  <p role="alert">
                    The saved reference is invalid. Replace or reset it to
                    reconnect.
                  </p>
                )}
                {value && (
                  <>
                    <p>Earliest expiry (UTC) · {value.expires}</p>
                    <p>{ca ? "Bundle" : "Leaf"} SHA-256</p>
                    <code className="certificate-fingerprint">
                      {value.fingerprint.slice(0, 32)}
                      <wbr />
                      {value.fingerprint.slice(32)}
                    </code>
                  </>
                )}
              </div>
              <div className="certificate-actions">
                <Button
                  variant="secondary"
                  disabled={busy}
                  onClick={() => request(ca ? "importCA" : "importClient")}
                >
                  {ca
                    ? configured
                      ? "Replace PEM"
                      : "Import PEM"
                    : configured
                      ? "Replace PEM pair"
                      : "Import PEM pair"}
                </Button>
                {configured && (
                  <Button
                    variant="secondary"
                    disabled={busy}
                    onClick={() => request(ca ? "removeCA" : "removeClient")}
                  >
                    {unavailable
                      ? ca
                        ? "Reset bundle"
                        : "Reset identity"
                      : ca
                        ? "Remove bundle"
                        : "Remove identity"}
                  </Button>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </>
  );
}
