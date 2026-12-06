import type { ReactElement } from "react";
import { Menu, MenuContent, MenuContextTrigger, MenuItem } from "@ui-sdk/react/menu";
import { api, type Id } from "../../lib/api";
import { useAct } from "../../lib/session";

/**
 * Whether a conversation shows in the sidebar's Conversations. The one open always does. A direct
 * message you closed (channels.close) doesn't, even under "All conversations", until something new
 * is posted there or you open it again. Otherwise the list folds to what's live: a mention of you,
 * or something unread in a conversation you hear from, unless "All conversations" is on.
 */
export function showsConversation(
  c: { closed?: boolean; unread: number; mentions: number; notify?: string },
  { open, all }: { open: boolean; all: boolean },
): boolean {
  if (open) return true;
  if (c.closed) return false;
  return all || c.mentions > 0 || (c.unread > 0 && c.notify !== "none");
}

/**
 * Closes a direct message for you, as in Slack. When it's the one open, `onLeave` moves away from it
 * first, so the view doesn't reopen it while it's still on screen.
 */
export function useCloseConversation(onLeave: () => void) {
  const close = useAct(api.channels.close);
  return (channelId: Id<"channels">, open: boolean) => {
    if (open) onLeave();
    return close({ channelId });
  };
}

/**
 * A direct message's row in the sidebar, with its right-click menu: Close conversation. The row's
 * own button is the menu's area, so Shift+F10 or the context-menu key opens it from the keyboard too.
 */
export function DirectMessageMenu({
  channelId,
  open,
  onLeave,
  children,
}: {
  channelId: Id<"channels">;
  /** Whether it's the conversation on screen. */
  open: boolean;
  /** Moves away from it, when it's the one open. */
  onLeave: () => void;
  /** The row's button. */
  children: ReactElement;
}) {
  const close = useCloseConversation(onLeave);
  return (
    <div>
      <Menu>
        <MenuContextTrigger render={children} />
        <MenuContent className="pop dm-menu" aria-label="Conversation">
          <MenuItem onSelect={() => void close(channelId, open)}>Close conversation</MenuItem>
        </MenuContent>
      </Menu>
    </div>
  );
}
