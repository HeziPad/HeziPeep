// Built-in profile pictures: drawn on the person's color (a 64×64 circle the Avatar component
// paints), so the same picture looks different for everyone who picks it. `var(--c)` is that color.

const W = "#fff";
const D = "#262b33";
const PINK = "#ff8fa3";
const ORANGE = "#ffa62b";
const SOFT = "rgba(255,255,255,.35)";

const eyes = (y: number, dx = 6, r = 2.6) => `<circle cx="${32 - dx}" cy="${y}" r="${r}" fill="${D}"/><circle cx="${32 + dx}" cy="${y}" r="${r}" fill="${D}"/>`;
const cheeks = (y: number, dx = 11) => `<circle cx="${32 - dx}" cy="${y}" r="2.6" fill="${PINK}" opacity=".7"/><circle cx="${32 + dx}" cy="${y}" r="2.6" fill="${PINK}" opacity=".7"/>`;

export const BUILTIN: { id: string; label: string; svg: string }[] = [
  {
    id: "chick", label: "Chick",
    svg: `<path d="M29 17q1-6 4-2q3-4 3 3" fill="none" stroke="${W}" stroke-width="2.5" stroke-linecap="round"/>
      <circle cx="32" cy="36" r="18" fill="${W}"/>${eyes(33, 6)}${cheeks(39, 11)}
      <path d="M28 38h8l-4 5z" fill="${ORANGE}" stroke="${ORANGE}" stroke-linejoin="round" stroke-width="1.5"/>`,
  },
  {
    id: "cat", label: "Cat",
    svg: `<path d="M16 32L18 13l12 9M48 32L46 13l-12 9" fill="${W}"/>
      <path d="M20 25l1-7 5 4M44 25l-1-7-5 4" fill="${PINK}"/>
      <ellipse cx="32" cy="37" rx="18" ry="15" fill="${W}"/>
      <ellipse cx="25" cy="35" rx="2.3" ry="3.2" fill="${D}"/><ellipse cx="39" cy="35" rx="2.3" ry="3.2" fill="${D}"/>
      <path d="M30 40h4l-2 2.5z" fill="${PINK}"/>
      <path d="M14 38l8 1M14 43l8-1M50 38l-8 1M50 43l-8-1" stroke="${D}" stroke-opacity=".45" stroke-width="1.2" stroke-linecap="round"/>`,
  },
  {
    id: "dog", label: "Dog",
    svg: `<ellipse cx="32" cy="35" rx="16" ry="17" fill="${W}"/>
      <ellipse cx="15.5" cy="31" rx="5.5" ry="11" transform="rotate(18 15.5 31)" fill="${D}" opacity=".75"/>
      <ellipse cx="48.5" cy="31" rx="5.5" ry="11" transform="rotate(-18 48.5 31)" fill="${D}" opacity=".75"/>
      ${eyes(32, 6)}<ellipse cx="32" cy="40" rx="4" ry="3" fill="${D}"/>
      <path d="M29.5 45q2.5 5 5 0z" fill="${PINK}"/>`,
  },
  {
    id: "fox", label: "Fox",
    svg: `<path d="M13 15l9 18 8-8zM51 15l-9 18-8-8z" fill="#ff8a3d"/><path d="M17 20l5 9 3-3zM47 20l-5 9-3-3z" fill="${D}" opacity=".5"/>
      <path d="M12 30q20-12 40 0q-6 18-20 22q-14-4-20-22z" fill="#ff8a3d"/>
      <path d="M14 34q8 2 18 18q-12-3-18-18zM50 34q-8 2-18 18q12-3 18-18z" fill="${W}"/>
      ${eyes(36, 8, 2.4)}<ellipse cx="32" cy="48" rx="2.6" ry="2" fill="${D}"/>`,
  },
  {
    id: "owl", label: "Owl",
    svg: `<path d="M17 22l5 6M47 22l-5 6" stroke="${W}" stroke-width="3" stroke-linecap="round"/>
      <ellipse cx="32" cy="38" rx="17" ry="18" fill="${SOFT}"/>
      <circle cx="25" cy="33" r="7" fill="${W}"/><circle cx="39" cy="33" r="7" fill="${W}"/>
      <circle cx="25" cy="33" r="3.2" fill="${D}"/><circle cx="39" cy="33" r="3.2" fill="${D}"/>
      <path d="M29.5 40h5L32 45z" fill="${ORANGE}"/>
      <path d="M24 49q2 2 4 0q2 2 4 0q2 2 4 0q2 2 4 0" fill="none" stroke="${W}" stroke-width="1.6" stroke-linecap="round"/>`,
  },
  {
    id: "bear", label: "Bear",
    svg: `<circle cx="18" cy="20" r="6.5" fill="#a5714b"/><circle cx="46" cy="20" r="6.5" fill="#a5714b"/>
      <circle cx="18" cy="20" r="3" fill="#e8c9a8"/><circle cx="46" cy="20" r="3" fill="#e8c9a8"/>
      <circle cx="32" cy="35" r="18" fill="#a5714b"/>${eyes(31, 7)}
      <ellipse cx="32" cy="41" rx="8" ry="6" fill="#e8c9a8"/><ellipse cx="32" cy="38.5" rx="3" ry="2.2" fill="${D}"/>`,
  },
  {
    id: "panda", label: "Panda",
    svg: `<circle cx="17" cy="20" r="6.5" fill="${D}"/><circle cx="47" cy="20" r="6.5" fill="${D}"/>
      <circle cx="32" cy="35" r="18" fill="${W}"/>
      <ellipse cx="24.5" cy="33" rx="4.5" ry="6" transform="rotate(25 24.5 33)" fill="${D}"/>
      <ellipse cx="39.5" cy="33" rx="4.5" ry="6" transform="rotate(-25 39.5 33)" fill="${D}"/>
      <circle cx="25" cy="32.5" r="1.6" fill="${W}"/><circle cx="39" cy="32.5" r="1.6" fill="${W}"/>
      <ellipse cx="32" cy="41" rx="3" ry="2.2" fill="${D}"/>`,
  },
  {
    id: "rabbit", label: "Rabbit",
    svg: `<ellipse cx="24" cy="16" rx="5" ry="13" fill="${W}"/><ellipse cx="40" cy="16" rx="5" ry="13" fill="${W}"/>
      <ellipse cx="24" cy="17" rx="2.2" ry="9" fill="${PINK}"/><ellipse cx="40" cy="17" rx="2.2" ry="9" fill="${PINK}"/>
      <circle cx="32" cy="38" r="16" fill="${W}"/>${eyes(36, 6)}${cheeks(42, 10)}
      <path d="M30 41h4l-2 2z" fill="${PINK}"/><rect x="30" y="44" width="4" height="4" rx="1" fill="${D}" opacity=".2"/>`,
  },
  {
    id: "penguin", label: "Penguin",
    svg: `<ellipse cx="32" cy="36" rx="17" ry="20" fill="${D}"/><ellipse cx="32" cy="40" rx="12" ry="15" fill="${W}"/>
      <circle cx="27" cy="31" r="2.4" fill="${D}"/><circle cx="37" cy="31" r="2.4" fill="${D}"/>
      <path d="M28.5 35h7L32 39.5z" fill="${ORANGE}"/>
      <ellipse cx="26" cy="56" rx="4" ry="2" fill="${ORANGE}"/><ellipse cx="38" cy="56" rx="4" ry="2" fill="${ORANGE}"/>`,
  },
  {
    id: "frog", label: "Frog",
    svg: `<circle cx="22" cy="24" r="7.5" fill="#6cc24a"/><circle cx="42" cy="24" r="7.5" fill="#6cc24a"/>
      <circle cx="22" cy="24" r="4.5" fill="${W}"/><circle cx="42" cy="24" r="4.5" fill="${W}"/>
      <circle cx="22" cy="24.5" r="2.3" fill="${D}"/><circle cx="42" cy="24.5" r="2.3" fill="${D}"/>
      <ellipse cx="32" cy="39" rx="20" ry="14" fill="#6cc24a"/>
      <path d="M22 40q10 8 20 0" fill="none" stroke="${D}" stroke-width="2" stroke-linecap="round"/>${cheeks(38, 15)}`,
  },
  {
    id: "koala", label: "Koala",
    svg: `<circle cx="15" cy="27" r="9" fill="#b7bec7"/><circle cx="49" cy="27" r="9" fill="#b7bec7"/>
      <circle cx="15" cy="27" r="5" fill="${W}"/><circle cx="49" cy="27" r="5" fill="${W}"/>
      <circle cx="32" cy="36" r="17" fill="#b7bec7"/>${eyes(33, 7, 2.3)}
      <ellipse cx="32" cy="40" rx="4.5" ry="6" fill="${D}"/>`,
  },
  {
    id: "mouse", label: "Mouse",
    svg: `<circle cx="18" cy="23" r="10" fill="#c9ced6"/><circle cx="46" cy="23" r="10" fill="#c9ced6"/>
      <circle cx="18" cy="23" r="6" fill="${PINK}"/><circle cx="46" cy="23" r="6" fill="${PINK}"/>
      <ellipse cx="32" cy="39" rx="14" ry="13" fill="#c9ced6"/>${eyes(37, 5, 2.2)}
      <circle cx="32" cy="44" r="2" fill="${PINK}"/>
      <path d="M16 42l9 1M16 47l9-2M48 42l-9 1M48 47l-9-2" stroke="${D}" stroke-opacity=".4" stroke-width="1.1" stroke-linecap="round"/>`,
  },
  {
    id: "pig", label: "Pig",
    svg: `<path d="M15 26l2-12 10 7zM49 26l-2-12-10 7z" fill="#ffb3c1"/>
      <circle cx="32" cy="36" r="18" fill="#ffb3c1"/>${eyes(31, 7, 2.3)}
      <ellipse cx="32" cy="41" rx="7.5" ry="5.5" fill="${PINK}"/>
      <ellipse cx="29.3" cy="41" rx="1.4" ry="2" fill="${D}" opacity=".6"/><ellipse cx="34.7" cy="41" rx="1.4" ry="2" fill="${D}" opacity=".6"/>`,
  },
  {
    id: "lion", label: "Lion",
    svg: `<circle cx="32" cy="34" r="22" fill="#d98d2b"/>
      <circle cx="32" cy="35" r="15" fill="#f5c26b"/>${eyes(32, 5.5, 2.2)}
      <path d="M29 37.5h6l-3 3z" fill="${D}"/><path d="M29 43q3 2 6 0" fill="none" stroke="${D}" stroke-width="1.5" stroke-linecap="round"/>`,
  },
  {
    id: "ghost", label: "Ghost",
    svg: `<path d="M16 54V32a16 16 0 0 1 32 0v22l-5.3-4-5.4 4-5.3-4-5.3 4-5.4-4z" fill="${W}"/>
      <ellipse cx="26" cy="32" rx="2.6" ry="3.6" fill="${D}"/><ellipse cx="38" cy="32" rx="2.6" ry="3.6" fill="${D}"/>
      <ellipse cx="32" cy="41" rx="3" ry="2.4" fill="${D}"/>`,
  },
  {
    id: "robot", label: "Robot",
    svg: `<path d="M32 13v6" stroke="${W}" stroke-width="2.5"/><circle cx="32" cy="12" r="3" fill="${ORANGE}"/>
      <rect x="15" y="19" width="34" height="30" rx="8" fill="${W}"/>
      <rect x="11" y="29" width="4" height="10" rx="2" fill="${W}"/><rect x="49" y="29" width="4" height="10" rx="2" fill="${W}"/>
      <circle cx="25" cy="31" r="4.5" fill="var(--c)"/><circle cx="39" cy="31" r="4.5" fill="var(--c)"/>
      <circle cx="25" cy="31" r="1.8" fill="${W}"/><circle cx="39" cy="31" r="1.8" fill="${W}"/>
      <rect x="23" y="40" width="18" height="4" rx="2" fill="${D}" opacity=".7"/>`,
  },
  {
    id: "rocket", label: "Rocket",
    svg: `<path d="M32 10c9 7 11 19 8 31H24c-3-12-1-24 8-31z" fill="${W}"/>
      <circle cx="32" cy="26" r="5" fill="var(--c)" stroke="${D}" stroke-opacity=".25" stroke-width="2"/>
      <path d="M24 33l-7 10h8zM40 33l7 10h-8z" fill="#ff6b5b"/>
      <path d="M27 44h10l-5 11z" fill="${ORANGE}"/><path d="M29.5 44h5L32 50z" fill="#ffe08a"/>`,
  },
  {
    id: "star", label: "Star",
    svg: `<path d="M32 10l6.6 13.4 14.8 2.2-10.7 10.4 2.5 14.7L32 43.8 18.8 50.7l2.5-14.7L10.6 25.6l14.8-2.2z" fill="#ffd34d" stroke="#ffd34d" stroke-width="3" stroke-linejoin="round"/>
      ${eyes(31, 4.5, 2)}<path d="M29 36q3 3 6 0" fill="none" stroke="${D}" stroke-width="1.6" stroke-linecap="round"/>`,
  },
  {
    id: "heart", label: "Heart",
    svg: `<path d="M32 52S12 40 12 25.5A10 10 0 0 1 32 21a10 10 0 0 1 20 4.5C52 40 32 52 32 52z" fill="${W}"/>
      <path d="M19 26a6 6 0 0 1 6-6" fill="none" stroke="var(--c)" stroke-opacity=".35" stroke-width="3" stroke-linecap="round"/>`,
  },
  {
    id: "coffee", label: "Coffee",
    svg: `<path d="M26 12q-3 4 0 8M33 11q-3 4 0 8M40 12q-3 4 0 8" fill="none" stroke="${W}" stroke-width="2" stroke-linecap="round" opacity=".8"/>
      <path d="M16 25h30v14a12 12 0 0 1-12 12h-6a12 12 0 0 1-12-12z" fill="${W}"/>
      <path d="M46 29h3a5 5 0 0 1 0 10h-3" fill="none" stroke="${W}" stroke-width="3.5"/>
      <rect x="12" y="51" width="38" height="4" rx="2" fill="${W}" opacity=".7"/>
      <ellipse cx="31" cy="27" rx="13" ry="1.8" fill="#8b5a3c"/>`,
  },
  {
    id: "planet", label: "Planet",
    svg: `<circle cx="32" cy="32" r="14" fill="${W}"/>
      <path d="M22 27q6 3 6 8M38 22q-2 5 3 8" fill="none" stroke="var(--c)" stroke-opacity=".3" stroke-width="3" stroke-linecap="round"/>
      <ellipse cx="32" cy="32" rx="25" ry="7" transform="rotate(-20 32 32)" fill="none" stroke="#ffd34d" stroke-width="3"/>
      <path d="M18.5 26A14 14 0 0 1 45.5 26" fill="${W}" transform="rotate(-20 32 32)"/>
      <circle cx="12" cy="14" r="1.6" fill="${W}"/><circle cx="52" cy="50" r="1.3" fill="${W}"/><circle cx="50" cy="12" r="1" fill="${W}"/>`,
  },
  {
    id: "leaf", label: "Leaf",
    svg: `<path d="M48 14C24 14 14 26 16 48c22 2 34-8 32-34z" fill="${W}"/>
      <path d="M16 48L40 24M27 37v-9M33 31h8M23 41h-6" fill="none" stroke="var(--c)" stroke-opacity=".45" stroke-width="2.2" stroke-linecap="round"/>`,
  },
  {
    id: "cactus", label: "Cactus",
    svg: `<path d="M27 44V18a5 5 0 0 1 10 0v26z" fill="#5fbf6b"/>
      <path d="M27 33h-5a4 4 0 0 1-4-4v-6a3 3 0 0 1 6 0v4h3zM37 29h5v-8a3 3 0 0 1 6 0v8a6 6 0 0 1-6 6h-5z" fill="#5fbf6b"/>
      ${eyes(25, 2.6, 1.4)}<path d="M30.5 29q1.5 1.5 3 0" fill="none" stroke="${D}" stroke-width="1.2" stroke-linecap="round"/>
      <path d="M19 44h26l-3 12H22z" fill="#e0763a"/><rect x="17" y="42" width="30" height="5" rx="2" fill="#f08a4b"/>`,
  },
  {
    id: "music", label: "Music",
    svg: `<path d="M26 44V18l22-5v26" fill="none" stroke="${W}" stroke-width="4" stroke-linejoin="round"/>
      <path d="M26 24l22-5" stroke="${W}" stroke-width="6"/>
      <ellipse cx="20.5" cy="45" rx="6.5" ry="5" fill="${W}"/><ellipse cx="42.5" cy="40" rx="6.5" ry="5" fill="${W}"/>`,
  },
];

export function builtinSvg(key: string): string | null {
  if (!key.startsWith("b:")) return null;
  return BUILTIN.find((b) => b.id === key.slice(2))?.svg ?? null;
}
