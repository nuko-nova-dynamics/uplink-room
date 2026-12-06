import type { Locator } from "@playwright/test";

// Playwright serializes these callbacks into the gym page; keep them self-contained.
export function markOverlayStep(visible: Element[], step: { phase: "before" | "after"; token: string }): number {
  let opened = 0;
  for (const el of visible) {
    const identity = step.token + ":" + (el.getAttribute("role") ?? "");
    if (step.phase === "before") el.setAttribute("data-gym-before", identity);
    else if (el.getAttribute("data-gym-before") !== identity) {
      el.setAttribute("data-gym-opened", step.token);
      opened++;
    }
  }
  return opened;
}

export function menuLabel(el: Element): string {
  return (el.getAttribute("aria-label") || el.getAttribute("title") || (el as HTMLElement).innerText || el.textContent || "")
    .trim().replace(/\s+/g, " ");
}

export const MENU_ITEMS = ':is([role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"], button):not(:disabled):not([aria-disabled="true"])';

export interface MenuChoice { index: number; label: string }

/** Reload and open the original menu for each choice. Never traverse the resulting dialog or
 * submenu: its buttons are only audited. A failed replay must not erase later siblings. */
export async function visitMenuChoices(
  choices: MenuChoice[],
  openMenu: () => Promise<Pick<Locator, "nth"> | null>,
  openChoice: (item: Locator) => Promise<string | null>,
  capture: (choice: MenuChoice, scope: string) => Promise<void>,
  missed: (choice: MenuChoice, error: unknown) => void,
): Promise<void> {
  for (const choice of choices) {
    try {
      const items = await openMenu();
      if (!items) throw new Error("The parent menu did not reopen.");
      const item = items.nth(choice.index);
      if (!await item.count() || await item.evaluate(menuLabel) !== choice.label) throw new Error("The menu choice changed on reload.");
      const opened = await openChoice(item);
      if (opened) await capture(choice, opened);
    } catch (e) {
      missed(choice, e);
    }
  }
}
