import * as vscode from "vscode";
import {
  createHash,
  createPrivateKey,
  randomUUID,
  X509Certificate,
} from "node:crypto";
import { constants } from "node:fs";
import { lstat, mkdir, open, unlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { UserError } from "./errors.js";
import type { NativeCertificates } from "./managed.js";
import type {
  CertificateAction,
  CertificateSummary,
  CertificateStatus,
} from "./settings.js";

type Context = vscode.ExtensionContext;
type Kind = "ca" | "client";
type Entry = CertificateSummary & { id: string };
const indexKey = (kind: Kind) => "colossus.certificates.v1." + kind;
const secretKey = (id: string) => "colossus.clientIdentity.v1." + id;
const digest = (bytes: Buffer | string) =>
  createHash("sha256").update(bytes).digest("hex");
const maxCA = 4 * 1024 * 1024;
const maxIdentity = 64 * 1024;
const unavailable =
  "Cannot read the imported certificates. Replace or remove them in Global → Certificates.";
const invalidClient =
  "Select a leaf-first PEM certificate chain and its matching unencrypted private key, up to 64 KiB each.";
const invalidCA =
  "Select a PEM bundle containing only CA certificates, up to 256 certificates and 4 MiB.";

function entry(context: Context, kind: Kind): Entry | undefined {
  const item = context.globalState?.get<Entry>(indexKey(kind));
  if (item === undefined) return;
  if (
    !item ||
    typeof item.id !== "string" ||
    !/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/u.test(item.id) ||
    typeof item.fingerprint !== "string" ||
    !/^[0-9a-f]{64}$/u.test(item.fingerprint) ||
    !Number.isInteger(item.count) ||
    item.count < 1 ||
    item.count > (kind === "ca" ? 256 : 16) ||
    typeof item.expires !== "string" ||
    !/^\d{4}-\d{2}-\d{2}$/u.test(item.expires)
  )
    throw new UserError(unavailable);
  return item;
}

// A broken reference must block connections, but leave the settings page
// usable. Never use an unverified ID to open or delete a file or secret.
function editableEntry(context: Context, kind: Kind) {
  try {
    return entry(context, kind);
  } catch {
    return null;
  }
}

export function certificateStatus(context: Context): CertificateStatus {
  const status: CertificateStatus = {};
  for (const kind of ["ca", "client"] as const) {
    const value = editableEntry(context, kind);
    if (value === null) (status.unavailable ??= []).push(kind);
    else if (value) {
      const { count, fingerprint, expires } = value;
      status[kind] = { count, fingerprint, expires };
    }
  }
  return status;
}

export function certificateRevision(context: Context) {
  return digest(
    JSON.stringify({
      ca: context.globalState?.get(indexKey("ca")),
      client: context.globalState?.get(indexKey("client")),
    }),
  );
}

// Only a native file selection can supply a path. Never accept paths from a
// workspace setting, use a shell, or send an exception from the OS to a view.
async function pick(title: string, purpose: "ca" | "chain" | "key") {
  const selected = await vscode.window.showOpenDialog({
    canSelectMany: false,
    canSelectFiles: true,
    canSelectFolders: false,
    title,
    openLabel: "Select",
    filters:
      purpose === "key"
        ? { "PEM private key": ["key", "pem"] }
        : { "PEM certificates": ["pem", "crt", "cer"] },
  });
  const uri = selected?.[0];
  if (!uri) return;
  if (uri.scheme !== "file" || uri.authority)
    throw new UserError("Choose a local file on the VS Code extension host.");
  const limit = purpose === "ca" ? maxCA : maxIdentity;
  try {
    const before = await lstat(uri.fsPath);
    if (!before.isFile() || !before.size || before.size > limit)
      throw new Error();
    const file = await open(
      uri.fsPath,
      constants.O_RDONLY |
        (process.platform === "win32"
          ? 0
          : constants.O_NOFOLLOW | constants.O_NONBLOCK),
    );
    try {
      const info = await file.stat();
      if (
        !info.isFile() ||
        info.dev !== before.dev ||
        info.ino !== before.ino ||
        info.size !== before.size
      )
        throw new Error();
      const buffer = Buffer.alloc(info.size + 1);
      try {
        let offset = 0;
        while (offset < buffer.length) {
          const { bytesRead } = await file.read(
            buffer,
            offset,
            buffer.length - offset,
            offset,
          );
          if (!bytesRead) break;
          offset += bytesRead;
        }
        if (offset !== info.size) throw new Error();
        return buffer.toString("utf8", 0, offset);
      } finally {
        buffer.fill(0);
      }
    } finally {
      await file.close();
    }
  } catch {
    throw new UserError(purpose === "ca" ? invalidCA : invalidClient);
  }
}

function parseChain(pem: string, ca: boolean) {
  // The runtime reads PEM delimiters at the start of a line. OpenSSL also
  // accepts looser encodings that would fail after a working import was retired.
  const pattern =
    /^-----BEGIN CERTIFICATE-----\r?\n([A-Za-z0-9+/=\r\n]+)\r?\n-----END CERTIFICATE-----(?=\r?\n|$)/gmu;
  const chain: X509Certificate[] = [];
  for (const [block, body] of pem.matchAll(pattern)) {
    if (chain.length >= (ca ? 256 : 16)) throw new Error();
    const certificate = new X509Certificate(block);
    if (certificate.raw.toString("base64") !== body!.replace(/[\r\n]/gu, ""))
      throw new Error();
    chain.push(certificate);
  }
  if (!chain.length || pem.replace(pattern, "").replace(/\r?\n/gu, ""))
    throw new Error();
  if (ca && chain.some((cert) => !cert.ca)) throw new Error();
  const leaf = chain[0]!;
  if (!ca && leaf.ca) throw new Error();
  const expires = new Date(
    Math.min(...chain.map((cert) => Date.parse(cert.validTo))),
  )
    .toISOString()
    .slice(0, 10);
  const summary: CertificateSummary = {
    count: chain.length,
    expires,
    fingerprint: digest(ca ? pem : leaf.raw),
  };
  return { leaf, summary };
}

function clientSummary(certificate: string, key: string) {
  try {
    if (
      !/^(?:\r?\n)*-----BEGIN ((?:EC |RSA )?PRIVATE KEY)-----\r?\n[A-Za-z0-9+/=\r\n]+\r?\n-----END \1-----(?:\r?\n)*$/u.test(
        key,
      )
    )
      throw new Error();
    const { leaf, summary } = parseChain(certificate, false);
    if (!leaf.checkPrivateKey(createPrivateKey(key))) throw new Error();
    return summary;
  } catch {
    throw new UserError(invalidClient);
  }
}

export async function nativeCertificates(
  context: Context,
): Promise<NativeCertificates> {
  const revision = certificateRevision(context);
  const ca = entry(context, "ca");
  const client = entry(context, "client");
  const result: NativeCertificates = {};
  if (ca) result.ca = { id: ca.id, sha256: ca.fingerprint };
  if (client) {
    try {
      const { certificate, key } = JSON.parse(
        (await context.secrets.get(secretKey(client.id))) ?? "null",
      );
      if (
        typeof certificate !== "string" ||
        typeof key !== "string" ||
        Buffer.byteLength(certificate) > maxIdentity ||
        Buffer.byteLength(key) > maxIdentity ||
        clientSummary(certificate, key).fingerprint !== client.fingerprint
      )
        throw new Error();
      result.client = { certificate, key };
    } catch {
      throw new UserError(unavailable);
    }
  }
  if (revision !== certificateRevision(context))
    throw new UserError("Certificates changed. Retry the connection.");
  return result;
}

async function caPath(context: Context, id: string) {
  const directory = join(context.globalStorageUri.fsPath, "certificates");
  await mkdir(directory, { mode: 0o700, recursive: true });
  if (!(await lstat(directory)).isDirectory()) throw new UserError(unavailable);
  return join(directory, id + ".pem");
}

async function discard(context: Context, kind: Kind, id: string) {
  if (kind === "client") return context.secrets.delete(secretKey(id));
  try {
    await unlink(await caPath(context, id));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

export async function editCertificates(
  context: Context,
  action: CertificateAction,
  guard: () => Promise<void>,
  confirm: (title: string, detail: string) => Promise<void>,
  committed: () => Promise<void>,
) {
  await guard();
  const kind = action === "importCA" || action === "removeCA" ? "ca" : "client";
  const previous = editableEntry(context, kind);
  const remove = action === "removeCA" || action === "removeClient";
  if (remove && previous === undefined)
    throw new UserError("That certificate is no longer configured.");
  let next: Entry | undefined;
  let value: string | undefined;
  if (!remove) {
    const id = randomUUID();
    if (kind === "ca") {
      value = await pick("Choose a trusted CA bundle", "ca");
      if (!value) return false;
      try {
        next = { id, ...parseChain(value, true).summary };
      } catch {
        throw new UserError(invalidCA);
      }
    } else {
      const certificate = await pick(
        "Choose the client certificate chain",
        "chain",
      );
      if (!certificate) return false;
      await guard();
      const key = await pick("Choose the matching private key", "key");
      if (!key) return false;
      next = { id, ...clientSummary(certificate, key) };
      value = JSON.stringify({ certificate, key });
    }
  }
  await guard();
  const subject = kind === "ca" ? "CA bundle" : "client identity";
  const target = next ?? previous;
  const resetting = previous === null;
  const operation = remove
    ? resetting
      ? "Reset"
      : "Remove"
    : previous === undefined
      ? "Import"
      : "Replace";
  await confirm(
    operation + " the global " + subject + "?",
    "Applies to model discovery and permitted Managed Local connections in every workspace on this VS Code host. Other windows must restart their agents." +
      (remove
        ? ""
        : kind === "ca"
          ? "\nOnly trust CAs you recognize. These issuers can authenticate services you connect to."
          : "\nPermitted TLS servers requesting client authentication may receive this identity. The key stays in VS Code SecretStorage and the native runtime.") +
      (resetting
        ? "\nThe saved reference is invalid. This clears the reference without accessing the old file or secret."
        : "") +
      (target
        ? "\n\n" +
          target.count +
          (target.count === 1 ? " certificate" : " certificates") +
          " · earliest expiry " +
          target.expires +
          "\n" +
          (kind === "ca" ? "Bundle" : "Leaf") +
          " SHA-256\n" +
          target.fingerprint
        : ""),
  );
  await guard();
  let staged = false;
  try {
    if (next && value) {
      if (kind === "ca")
        await writeFile(await caPath(context, next.id), value, {
          flag: "wx",
          mode: 0o600,
        });
      else await context.secrets.store(secretKey(next.id), value);
      staged = true;
    }
    await guard();
    await context.globalState.update(indexKey(kind), next);
  } catch (error) {
    if (next && staged) await discard(context, kind, next.id);
    if (error instanceof UserError) throw error;
    throw new UserError(
      "The certificate change could not be saved. Check VS Code storage permissions.",
    );
  }
  await committed();
  if (previous) {
    try {
      await discard(context, kind, previous.id);
    } catch {
      if (entry(context, kind)?.id === next?.id) {
        await context.globalState.update(indexKey(kind), previous);
        if (next) await discard(context, kind, next.id);
      }
      throw new UserError(
        "The previous certificate could not be removed. Check VS Code storage and retry.",
      );
    }
  }
  return true;
}
