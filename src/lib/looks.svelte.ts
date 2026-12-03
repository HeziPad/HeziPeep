// How people look (name, color, picture), shared by every Avatar so components only pass an id.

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

export function setLooks(entries: { id: string; name: string; color?: string; avatar?: string }[]) {
  for (const e of entries) {
    const cur = looks.byId[e.id];
    const color = e.color ?? cur?.color ?? "";
    const avatar = e.avatar ?? cur?.avatar ?? "";
    if (!cur || cur.name !== e.name || cur.color !== color || cur.avatar !== avatar) {
      looks.byId[e.id] = { name: e.name, color, avatar };
    }
  }
}
