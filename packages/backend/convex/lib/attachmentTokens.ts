import type { Doc } from "../_generated/dataModel";
import { sha256 } from "./crypto";
import { roomError } from "./errors";

/** Deployment-only key; never stored with the attachment rows or backups. */
export const ATTACHMENT_TOKEN_KEY = "ATTACHMENT_TOKEN_KEY_V1";
type Binding = Pick<Doc<"attachments">, "messageId" | "storageId">;
type SealedToken = { iv: string; data: string };
const encoder = new TextEncoder();

function encode(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes));
}

function decode(encoded: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(atob(encoded), (char) => char.charCodeAt(0));
}

function binding(row: Binding): Uint8Array<ArrayBuffer> {
  return encoder.encode(JSON.stringify(["uplink-attachment-download-v1", row.messageId, row.storageId]));
}

async function tokenKey(): Promise<CryptoKey> {
  const value = process.env[ATTACHMENT_TOKEN_KEY];
  if (!value || !/^[0-9a-f]{64}$/.test(value)) {
    throw roomError("not_configured", `${ATTACHMENT_TOKEN_KEY} must be 32 random bytes encoded as lowercase hex.`);
  }
  return crypto.subtle.importKey(
    "raw", Uint8Array.from(value.match(/../g)!, (byte) => Number.parseInt(byte, 16)),
    "AES-GCM", false, ["encrypt", "decrypt"],
  );
}

async function seal(token: string, row: Binding, key: CryptoKey): Promise<SealedToken> {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const data = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: binding(row) }, key, encoder.encode(token));
  return { iv: encode(iv), data: encode(new Uint8Array(data)) };
}

/** Keep the old URL contract intact: lookup uses a digest; authorized message views can open the token. */
async function protectDownloadToken(token: string, row: Binding, key?: CryptoKey) {
  const ready = key ?? await tokenKey();
  const [tokenHash, sealedToken] = await Promise.all([sha256(token), seal(token, row, ready)]);
  return { tokenHash, sealedToken };
}

export async function newDownloadToken(row: Binding) {
  const token = `${crypto.randomUUID()}${crypto.randomUUID()}`.replaceAll("-", "");
  // Compatibility phase: until the deployment has the key, keep writing the legacy field.
  if (process.env[ATTACHMENT_TOKEN_KEY] === undefined) return { token };
  return protectDownloadToken(token, row);
}

export async function viewDownloadToken(row: Doc<"attachments">): Promise<string | null> {
  if (!row.sealedToken) return row.token ?? null;
  try {
    const data = await crypto.subtle.decrypt({
      name: "AES-GCM", iv: decode(row.sealedToken.iv), additionalData: binding(row),
    }, await tokenKey(), decode(row.sealedToken.data));
    return new TextDecoder().decode(data);
  } catch {
    // A missing or wrong key must not substitute a different credential or hide the message itself.
    return null;
  }
}

export async function migrationTokenProtection() {
  const key = await tokenKey();
  return (row: Doc<"attachments"> & { token: string }) => protectDownloadToken(row.token, row, key);
}
