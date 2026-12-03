// How people look (name, color, picture), shared by every Avatar so components only pass an id.

import { untrack } from "svelte";

export interface Look {
  name: string;
  color: string;
  avatar: string;
}

export const looks = $state<{
  /** Me, other people (from the peer list) and groups, by id. */
  byId: Record<string, Look>;
  me: string;
  /** Setting: show other people's pictures (off = initials). */
  showPictures: boolean;
  /** Settings: pictures shown in chats, emoji reactions shown. */
  inlineImages: boolean;
  showReactions: boolean;
}>({ byId: {}, me: "", showPictures: true, inlineImages: true, showReactions: true });

/**
 * Update looks from several sources at once; later entries for the same id win (pass the most
 * current source last). Doesn't track what it reads: called from an effect that would otherwise
 * depend on `looks.byId` and re-run itself, and two sources disagreeing on a name (a group's
 * stored member name vs. the person's new name) made that an endless loop that froze the app.
 */
export function setLooks(entries: { id: string; name: string; color?: string; avatar?: string }[]) {
  const merged = new Map<string, { id: string; name: string; color?: string; avatar?: string }>();
  for (const e of entries) {
    const prev = merged.get(e.id);
    merged.set(e.id, { id: e.id, name: e.name, color: e.color ?? prev?.color, avatar: e.avatar ?? prev?.avatar });
  }
  untrack(() => apply([...merged.values()]));
}

function apply(entries: { id: string; name: string; color?: string; avatar?: string }[]) {
  for (const e of entries) {
    const cur = looks.byId[e.id];
    const color = e.color ?? cur?.color ?? "";
    const avatar = e.avatar ?? cur?.avatar ?? "";
    if (!cur || cur.name !== e.name || cur.color !== color || cur.avatar !== avatar) {
      looks.byId[e.id] = { name: e.name, color, avatar };
    }
  }
}
