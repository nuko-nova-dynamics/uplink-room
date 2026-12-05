"use node";
/**
 * Outbound SEP-3415 Standard Webhooks delivery and endpoint verification in Convex's Node.js
 * runtime (ADR 0052). Every outbound HTTP request uses `guardedFetch` (ADR 0012): delivery-time
 * DNS/IP validation against private/local addresses, no redirects, and tight timeouts.
 */
import { timingSafeEqual } from "node:crypto";
import { v } from "convex/values";
import { internal } from "./_generated/api";
import { internalAction } from "./_generated/server";
import { BlockedAddressError, guardedFetch } from "./lib/a2a/guardedFetch";
import { openSecret, sealSecret } from "./lib/a2a/secrets";
import {
  makeWebhookId,
  signStandardWebhook,
  subscriptionSecretBinding,
  validateWhsecSecret,
  type WebhookErrorCategory,
} from "./lib/mcpEvents";

const DELIVERY_TIMEOUT_MS = 5_000;
const MAX_VERIFY_BODY_BYTES = 16 * 1024;
const WELL_KNOWN_PATH = "/.well-known/mcp-webhook-receiver.json";

function constantTimeEquals(a: string, b: string): boolean {
  const left = Buffer.from(a);
  const right = Buffer.from(b);
  return left.length === right.length && timingSafeEqual(left, right);
}

function classifyNetworkError(error: unknown, aborted: boolean): WebhookErrorCategory {
  if (aborted) return "timeout";
  if (error instanceof BlockedAddressError) return "connection_refused";
  const msg = (error instanceof Error ? error.message : String(error)).toLowerCase();
  if (msg.includes("cert") || msg.includes("tls") || msg.includes("ssl")) return "tls_error";
  if (msg.includes("timeout") || msg.includes("abort")) return "timeout";
  return "connection_refused";
}

async function readBoundedText(response: Response, maxBytes: number): Promise<string> {
  if (!response.body) return "";
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (total < maxBytes) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      total += value.byteLength;
    }
  } catch {
    // Partial read is enough.
  } finally {
    reader.cancel().catch(() => {});
  }
  const combined = new Uint8Array(Math.min(total, maxBytes));
  let offset = 0;
  for (const chunk of chunks) {
    const take = Math.min(chunk.byteLength, combined.byteLength - offset);
    combined.set(chunk.subarray(0, take), offset);
    offset += take;
    if (offset >= combined.byteLength) break;
  }
  return new TextDecoder().decode(combined);
}

/** Checks `/.well-known/mcp-webhook-receiver.json` on the callback URL's origin (SEP-3415 § Endpoint verification). */
async function wellKnownAllows(callbackUrl: string): Promise<boolean> {
  let target: URL;
  try {
    target = new URL(callbackUrl);
  } catch {
    return false;
  }
  const wellKnownUrl = `${target.origin}${WELL_KNOWN_PATH}`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), DELIVERY_TIMEOUT_MS);
  try {
    const response = await guardedFetch(wellKnownUrl, {
      method: "GET",
      headers: { accept: "application/json", "user-agent": "Uplink Room" },
      signal: controller.signal,
    });
    if (response.status !== 200) {
      response.body?.cancel().catch(() => {});
      return false;
    }
    const text = await readBoundedText(response, MAX_VERIFY_BODY_BYTES);
    const doc = JSON.parse(text) as { receivers?: unknown };
    if (!Array.isArray(doc.receivers)) return false;
    return doc.receivers.some(
      (prefix) =>
        typeof prefix === "string" && prefix.startsWith("/") && target.pathname.startsWith(prefix),
    );
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Verifies a callback URL (well-known document or signed `verification` challenge handshake) and
 * seals the `whsec_` signing secret with AES-GCM so the HTTP action never stores plaintext secrets.
 */
export const verifyAndSeal = internalAction({
  args: {
    agentId: v.id("agents"),
    subscriptionId: v.string(),
    url: v.string(),
    secret: v.string(),
    alreadyVerified: v.boolean(),
    existingCiphertext: v.optional(v.string()),
    existingIv: v.optional(v.string()),
  },
  handler: async (
    _ctx,
    args,
  ): Promise<
    | { ok: true; ciphertext: string; iv: string; secretChanged: boolean }
    | { ok: false; reason: WebhookErrorCategory }
  > => {
    const checked = validateWhsecSecret(args.secret);
    if (!checked.ok) return { ok: false, reason: "challenge_failed" };

    if (!args.alreadyVerified) {
      const viaWellKnown = await wellKnownAllows(args.url);
      if (!viaWellKnown) {
        const challenge = Buffer.from(crypto.getRandomValues(new Uint8Array(24))).toString("hex");
        const body = JSON.stringify({ type: "verification", challenge });
        const webhookId = makeWebhookId("verification");
        const timestampSec = Math.floor(Date.now() / 1000);
        const signature = await signStandardWebhook(checked.raw, webhookId, timestampSec, body);
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), DELIVERY_TIMEOUT_MS);
        try {
          const response = await guardedFetch(args.url, {
            method: "POST",
            headers: {
              "content-type": "application/json",
              "webhook-id": webhookId,
              "webhook-timestamp": String(timestampSec),
              "webhook-signature": signature,
              "x-mcp-subscription-id": args.subscriptionId,
              "user-agent": "Uplink Room",
            },
            body,
            signal: controller.signal,
          });
          if (response.status >= 300 && response.status < 400) {
            response.body?.cancel().catch(() => {});
            return { ok: false, reason: "challenge_failed" };
          }
          if (response.status < 200 || response.status >= 300) {
            response.body?.cancel().catch(() => {});
            return { ok: false, reason: "challenge_failed" };
          }
          const text = await readBoundedText(response, MAX_VERIFY_BODY_BYTES);
          let parsed: { challenge?: unknown } | null = null;
          try {
            parsed = JSON.parse(text) as { challenge?: unknown };
          } catch {
            parsed = null;
          }
          if (
            typeof parsed?.challenge !== "string" ||
            !constantTimeEquals(parsed.challenge, challenge)
          ) {
            return { ok: false, reason: "challenge_failed" };
          }
        } catch (error) {
          return { ok: false, reason: classifyNetworkError(error, controller.signal.aborted) };
        } finally {
          clearTimeout(timer);
        }
      }
    }

    const binding = subscriptionSecretBinding(args.agentId, args.url, args.subscriptionId);
    let secretChanged = false;
    if (args.existingCiphertext && args.existingIv) {
      try {
        const previous = await openSecret(
          { ciphertext: args.existingCiphertext, iv: args.existingIv },
          binding,
        );
        secretChanged = !constantTimeEquals(previous, args.secret);
      } catch {
        secretChanged = true;
      }
    }
    const sealed = await sealSecret(args.secret, binding);
    return { ok: true, ciphertext: sealed.ciphertext, iv: sealed.iv, secretChanged };
  },
});

/** Delivers one queued SEP-3415 `EventOccurrence` webhook POST with Standard Webhooks HMAC signing. */
export const deliver = internalAction({
  args: { deliveryDocId: v.id("mcpEventDeliveries") },
  handler: async (ctx, { deliveryDocId }) => {
    const claimed = await ctx.runQuery(internal.mcpEvents.claimDelivery, { deliveryDocId });
    if (claimed.kind === "skip") return null;
    if (claimed.kind === "filtered") {
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: "filtered",
      });
      return null;
    }
    if (claimed.kind === "revoked") {
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: "non_retryable",
        errorCategory: "http_4xx",
        skipGap: true,
      });
      return null;
    }

    const binding = subscriptionSecretBinding(claimed.agentId, claimed.url, claimed.subscriptionId);
    let primarySecret: string;
    try {
      primarySecret = await openSecret({ ciphertext: claimed.ciphertext, iv: claimed.iv }, binding);
    } catch {
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: "non_retryable",
        errorCategory: "http_4xx",
        skipGap: true,
      });
      return null;
    }
    const primary = validateWhsecSecret(primarySecret);
    if (!primary.ok) {
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: "non_retryable",
        errorCategory: "http_4xx",
        skipGap: true,
      });
      return null;
    }

    const rawBody = JSON.stringify(claimed.occurrence);
    const timestampSec = Math.floor(Date.now() / 1000);
    const signatures: string[] = [
      await signStandardWebhook(primary.raw, claimed.webhookId, timestampSec, rawBody),
    ];

    // Standard Webhooks multi-signature dual-signing during client secret rotation grace window.
    if (claimed.previousCiphertext && claimed.previousIv) {
      try {
        const prevSecret = await openSecret(
          { ciphertext: claimed.previousCiphertext, iv: claimed.previousIv },
          binding,
        );
        const prev = validateWhsecSecret(prevSecret);
        if (prev.ok) {
          signatures.push(
            await signStandardWebhook(prev.raw, claimed.webhookId, timestampSec, rawBody),
          );
        }
      } catch {
        // Ignore unreadable prior secret.
      }
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), DELIVERY_TIMEOUT_MS);
    try {
      const response = await guardedFetch(claimed.url, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "webhook-id": claimed.webhookId,
          "webhook-timestamp": String(timestampSec),
          "webhook-signature": signatures.join(" "),
          "x-mcp-subscription-id": claimed.subscriptionId,
          "user-agent": "Uplink Room",
        },
        body: rawBody,
        signal: controller.signal,
      });
      response.body?.cancel().catch(() => {});
      if (response.status >= 200 && response.status < 300) {
        await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
          deliveryDocId,
          outcome: "acked",
        });
        return null;
      }
      // SEP-3415: 410 Gone and 413 Payload Too Large are explicitly non-retryable.
      // For 413, the receiver is reachable and explicitly rejected the oversized event body, so
      // immediately notify it with a small signed SEP-3415 `gap` envelope.
      if (response.status === 410 || response.status === 413) {
        await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
          deliveryDocId,
          outcome: "non_retryable",
          errorCategory: "http_4xx",
          ...(response.status === 413 ? { immediateGap: true } : {}),
        });
        return null;
      }
      const category: WebhookErrorCategory =
        response.status >= 500 ? "http_5xx" : response.status >= 400 ? "http_4xx" : "http_4xx";
      const retryable =
        response.status === 408 ||
        response.status === 425 ||
        response.status === 429 ||
        response.status >= 500;
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: retryable ? "retryable" : "non_retryable",
        errorCategory: category,
      });
      return null;
    } catch (error) {
      const category = classifyNetworkError(error, controller.signal.aborted);
      const blocked = error instanceof BlockedAddressError;
      await ctx.runMutation(internal.mcpEvents.recordDeliveryResult, {
        deliveryDocId,
        outcome: blocked ? "non_retryable" : "retryable",
        errorCategory: category,
        ...(blocked ? { skipGap: true } : {}),
      });
      return null;
    } finally {
      clearTimeout(timer);
    }
  },
});

/** Sends a signed SEP-3415 `gap` envelope (`{ type: "gap", cursor }`) after abandoned deliveries. */
export const sendGap = internalAction({
  args: { subscriptionDocId: v.id("mcpEventSubscriptions") },
  handler: async (ctx, { subscriptionDocId }) => {
    const claimed = await ctx.runQuery(internal.mcpEvents.claimGap, { subscriptionDocId });
    if (claimed.kind === "skip") return null;
    if (claimed.kind === "defer") {
      await ctx.runMutation(internal.mcpEvents.recordGapResult, {
        subscriptionDocId,
        ackedGapSeq: claimed.ackedGapSeq,
        delivered: false,
      });
      return null;
    }

    const binding = subscriptionSecretBinding(claimed.agentId, claimed.url, claimed.subscriptionId);
    let primarySecret: string;
    try {
      primarySecret = await openSecret({ ciphertext: claimed.ciphertext, iv: claimed.iv }, binding);
    } catch {
      await ctx.runMutation(internal.mcpEvents.recordGapResult, {
        subscriptionDocId,
        ackedGapSeq: claimed.ackedGapSeq,
        delivered: false,
      });
      return null;
    }
    const primary = validateWhsecSecret(primarySecret);
    if (!primary.ok) {
      await ctx.runMutation(internal.mcpEvents.recordGapResult, {
        subscriptionDocId,
        ackedGapSeq: claimed.ackedGapSeq,
        delivered: false,
      });
      return null;
    }

    const rawBody = JSON.stringify({ type: "gap", cursor: claimed.cursor });
    const webhookId = makeWebhookId("gap");
    const timestampSec = Math.floor(Date.now() / 1000);
    const signatures: string[] = [
      await signStandardWebhook(primary.raw, webhookId, timestampSec, rawBody),
    ];

    if (claimed.previousCiphertext && claimed.previousIv) {
      try {
        const prevSecret = await openSecret(
          { ciphertext: claimed.previousCiphertext, iv: claimed.previousIv },
          binding,
        );
        const prev = validateWhsecSecret(prevSecret);
        if (prev.ok) {
          signatures.push(await signStandardWebhook(prev.raw, webhookId, timestampSec, rawBody));
        }
      } catch {
        // Ignore unreadable prior secret.
      }
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), DELIVERY_TIMEOUT_MS);
    let delivered = false;
    try {
      const response = await guardedFetch(claimed.url, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "webhook-id": webhookId,
          "webhook-timestamp": String(timestampSec),
          "webhook-signature": signatures.join(" "),
          "x-mcp-subscription-id": claimed.subscriptionId,
          "user-agent": "Uplink Room",
        },
        body: rawBody,
        signal: controller.signal,
      });
      response.body?.cancel().catch(() => {});
      delivered = response.status >= 200 && response.status < 300;
    } catch {
      delivered = false;
    } finally {
      clearTimeout(timer);
    }
    await ctx.runMutation(internal.mcpEvents.recordGapResult, {
      subscriptionDocId,
      ackedGapSeq: claimed.ackedGapSeq,
      delivered,
    });
    return null;
  },
});

/** Sends a signed SEP-3415 `terminated` envelope (`-32024 Forbidden`) when access is revoked. */
export const sendTerminated = internalAction({
  args: {
    subscriptionId: v.string(),
    agentId: v.id("agents"),
    url: v.string(),
    ciphertext: v.string(),
    iv: v.string(),
    reason: v.string(),
  },
  handler: async (_ctx, args) => {
    const binding = subscriptionSecretBinding(args.agentId, args.url, args.subscriptionId);
    let secret: string;
    try {
      secret = await openSecret({ ciphertext: args.ciphertext, iv: args.iv }, binding);
    } catch {
      return null;
    }
    const checked = validateWhsecSecret(secret);
    if (!checked.ok) return null;
    const rawBody = JSON.stringify({
      type: "terminated",
      error: { code: -32024, message: "Forbidden", data: { reason: args.reason } },
    });
    const webhookId = makeWebhookId("terminated");
    const timestampSec = Math.floor(Date.now() / 1000);
    const signature = await signStandardWebhook(checked.raw, webhookId, timestampSec, rawBody);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), DELIVERY_TIMEOUT_MS);
    try {
      const response = await guardedFetch(args.url, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "webhook-id": webhookId,
          "webhook-timestamp": String(timestampSec),
          "webhook-signature": signature,
          "x-mcp-subscription-id": args.subscriptionId,
          "user-agent": "Uplink Room",
        },
        body: rawBody,
        signal: controller.signal,
      });
      response.body?.cancel().catch(() => {});
    } catch {
      // Best-effort termination signal per SEP-3415.
    } finally {
      clearTimeout(timer);
    }
    return null;
  },
});
