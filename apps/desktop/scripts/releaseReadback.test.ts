import { createHash } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ReleaseError, storedSha512, verifyUploadedFile } from "./releaseReadback";

vi.mock("node:timers/promises", () => ({ setTimeout: vi.fn(async () => {}) }));

const url = "https://example.invalid/release.AppImage";
const name = "release.AppImage";
const body = "the original build";
const expected = createHash("sha512").update(body).digest("base64");
const fetchFile = vi.fn<typeof fetch>();
beforeEach(() => {
  fetchFile.mockReset();
  vi.mocked(sleep).mockClear();
  vi.stubGlobal("fetch", fetchFile);
  vi.spyOn(console, "log").mockImplementation(() => {});
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

test("a fresh upload recovers from an interrupted body and one wrong complete body", async () => {
  let pushed = false;
  const cutOff = new ReadableStream<Uint8Array>(
    {
      pull(controller) {
        if (pushed) controller.error(new TypeError("terminated"));
        else {
          pushed = true;
          controller.enqueue(new Uint8Array([1, 2, 3]));
        }
      },
    },
    { highWaterMark: 0 },
  );
  fetchFile
    .mockResolvedValueOnce(new Response(cutOff))
    .mockResolvedValueOnce(
      new Response("wrong", {
        headers: { etag: '"other"', "last-modified": "Wed, 02 Dec 2026 10:00:00 GMT" },
      }),
    )
    .mockResolvedValueOnce(new Response(body));
  await expect(verifyUploadedFile(url, name, expected)).resolves.toBeUndefined();
  expect(fetchFile).toHaveBeenCalledTimes(3);
  expect(vi.mocked(sleep).mock.calls).toEqual([[5_000], [10_000]]);
  expect(console.log).toHaveBeenCalledWith(expect.stringContaining("3 bytes (incomplete)"));
  expect(console.log).toHaveBeenCalledWith(
    expect.stringContaining('5 bytes, ETag "other", Last-Modified Wed, 02 Dec 2026 10:00:00 GMT'),
  );
});

test("the publish gate refuses persistent wrong bytes with no unbounded retries", async () => {
  fetchFile.mockImplementation(async () => new Response("wrong"));
  await expect(verifyUploadedFile(url, name, expected)).rejects.toThrow(ReleaseError);
  expect(fetchFile).toHaveBeenCalledTimes(4);
  expect(vi.mocked(sleep).mock.calls).toEqual([[5_000], [10_000], [15_000]]);
});

test("a new upload can appear after a cached miss", async () => {
  fetchFile
    .mockResolvedValueOnce(new Response(null, { status: 404 }))
    .mockResolvedValueOnce(new Response(body));
  await expect(verifyUploadedFile(url, name, expected)).resolves.toBeUndefined();
  expect(sleep).toHaveBeenCalledWith(15_000);
});

test("a read for an already-published path returns the actual digest without mismatch retry", async () => {
  const other = "previous build";
  fetchFile.mockResolvedValueOnce(new Response(other));
  await expect(storedSha512(url)).resolves.toBe(
    createHash("sha512").update(other).digest("base64"),
  );
  expect(fetchFile).toHaveBeenCalledOnce();
  expect(sleep).not.toHaveBeenCalled();
});
