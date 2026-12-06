import { join } from "node:path";
import { _electron as electron, expect, test } from "@playwright/test";

/** A tiny, script-free PDF tall enough to scroll at typical window sizes. */
function pdfFixture() {
  const stream = "BT /F1 24 Tf 72 1900 Td (Keyboard test) Tj ET";
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 2000] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  let pdf = "%PDF-1.7\n";
  const offsets = objects.map((body, i) => {
    const offset = pdf.length;
    pdf += `${i + 1} 0 obj\n${body}\nendobj\n`;
    return offset;
  });
  const xref = pdf.length;
  pdf += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const offset of offsets) pdf += `${String(offset).padStart(10, "0")} 00000 n \n`;
  pdf += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return pdf;
}

test("Tab reaches the PDF, Page Down scrolls it, and Shift+Tab leaves it without escaping the dialog", async ({}, info) => {
  const env = { ...process.env, UPLINK_START_PATH: "/harness.html#pdf-keyboard" } as Record<
    string,
    string
  >;
  delete env["ELECTRON_RUN_AS_NODE"];
  delete env["ELECTRON_RENDERER_URL"];
  const app = await electron.launch({
    args: [join(import.meta.dirname, ".."), `--user-data-dir=${info.outputPath("profile")}`],
    env,
  });
  try {
    const page = await app.firstWindow();
    // No network or team attachment is needed: the real viewer fetches only this fixture.
    await page.route("http://127.0.0.1:9876/pdf-keyboard.pdf", (route) =>
      route.fulfill({
        contentType: "application/pdf",
        headers: { "Access-Control-Allow-Origin": "*" },
        body: pdfFixture(),
      }),
    );
    const trigger = page.getByRole("button", { name: /Keyboard test\.pdf/ });
    await trigger.focus();
    await page.keyboard.press("Enter");

    const dialog = page.getByRole("dialog", { name: "Keyboard test.pdf" });
    const download = dialog.getByRole("button", { name: "Download" });
    const close = dialog.getByRole("button", { name: "Close" });
    const iframe = dialog.locator("iframe.pdf-frame");
    const frame = iframe.contentFrame();
    await expect(frame.locator(".page[data-rendered='true'] canvas")).toBeVisible();
    await expect(download).toBeFocused();

    await page.keyboard.press("Tab");
    await expect(close).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(iframe).toBeFocused();
    const scrollTop = () =>
      frame.locator("body").evaluate((body) => Math.max(body.scrollTop, window.scrollY));
    const before = await scrollTop();
    await page.keyboard.press("PageDown");
    await expect.poll(scrollTop).toBeGreaterThan(before);

    await page.keyboard.press("Tab");
    await expect(download).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(iframe).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(close).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(download).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(trigger).toBeFocused();
  } finally {
    await app.close();
  }
});
