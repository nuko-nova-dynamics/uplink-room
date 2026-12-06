import { createHash } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";

export class ReleaseError extends Error {}

async function readSha512(url: string): Promise<string | null> {
  const checkUrl = new URL(url);
  checkUrl.searchParams.set("release-check", String(Date.now()));
  const response = await fetch(checkUrl, { cache: "no-store" });
  let bytes = 0;
  let complete = false;
  try {
    if (response.status === 404) return null;
    if (!response.ok || !response.body) {
      throw new ReleaseError(`downloading ${url} answered ${response.status}.`);
    }
    const hash = createHash("sha512");
    for await (const chunk of response.body as AsyncIterable<Uint8Array>) {
      bytes += chunk.byteLength;
      hash.update(chunk);
    }
    complete = true;
    return hash.digest("base64");
  } finally {
    console.log(
      `Read ${url}: HTTP ${response.status}, ${bytes} bytes${!complete && response.ok ? " (incomplete)" : ""}, ETag ${response.headers.get("etag") ?? "none"}, Last-Modified ${response.headers.get("last-modified") ?? "none"}.`,
    );
    if (response.body && !response.bodyUsed) await response.body.cancel().catch(() => {});
  }
}

/** Retry interrupted reads. Only a fresh upload gets visibility and mismatch retries. */
export async function storedSha512(
  url: string,
  expected?: { name: string; sha512: string },
): Promise<string | null> {
  let failures = 0;
  let missing = 0;
  for (;;) {
    let stored: string | null;
    try {
      stored = await readSha512(url);
    } catch (error) {
      if (error instanceof ReleaseError || ++failures >= 4) throw error;
      console.log(
        `Reading ${url} back failed (${String(error)}); trying again (${failures + 1} of 4).`,
      );
      await sleep(5_000 * failures);
      continue;
    }
    if (!expected || stored === expected.sha512) return stored;
    if (stored === null) {
      // A deleted path can still answer 404 from the CDN while a fresh upload becomes visible.
      if (++missing > 8) return null;
      console.log(
        `${expected.name} doesn't read back yet; checking again in 15 seconds (${missing} of 8).`,
      );
      await sleep(15_000);
    } else {
      // Interrupted reads and wrong bodies share one budget, rather than multiplying retries.
      if (++failures >= 4) return stored;
      console.log(
        `${expected.name} reads back with sha512 ${stored}, not ${expected.sha512}; checking again (${failures + 1} of 4).`,
      );
      await sleep(5_000 * failures);
    }
  }
}

/** The feed must not move until every new file actually reads back with the expected digest. */
export async function verifyUploadedFile(url: string, name: string, sha512: string): Promise<void> {
  const stored = await storedSha512(url, { name, sha512 });
  if (stored !== sha512) {
    throw new ReleaseError(`${name} reads back with sha512 ${stored}, not ${sha512}.`);
  }
}
