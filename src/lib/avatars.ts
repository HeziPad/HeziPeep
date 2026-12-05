// Built-in profile pictures: 90 chicks, each a small WebP in `static/avatars/<id>.webp` (128 px, cut
// from one sheet; the area outside the circle is filled with the picture's own background, so they
// also fill a group's rounded square). Saved in settings as `b:<id>`; an unknown id shows initials.

import { t, type Key } from "$lib/i18n/index.svelte";

const LIST: { id: string; label: string }[] = [
  { id: "pirate", label: "Pirate" },
  { id: "nerd", label: "Nerd" },
  { id: "ninja", label: "Ninja" },
  { id: "astronaut", label: "Astronaut" },
  { id: "king", label: "King" },
  { id: "angel", label: "Angel" },
  { id: "devil", label: "Devil" },
  { id: "detective", label: "Detective" },
  { id: "chef", label: "Chef" },
  { id: "artist", label: "Artist" },
  { id: "wizard", label: "Wizard" },
  { id: "vampire", label: "Vampire" },
  { id: "gamer", label: "Gamer" },
  { id: "builder", label: "Builder" },
  { id: "firefighter", label: "Firefighter" },
  { id: "doctor", label: "Doctor" },
  { id: "scientist", label: "Scientist" },
  { id: "cowboy", label: "Cowboy" },
  { id: "soccer", label: "Soccer" },
  { id: "athlete", label: "Athlete" },
  { id: "rocker", label: "Rocker" },
  { id: "pharaoh", label: "Pharaoh" },
  { id: "cactus", label: "Cactus" },
  { id: "reindeer", label: "Reindeer" },
  { id: "snowman", label: "Snowman" },
  { id: "panda", label: "Panda" },
  { id: "fox", label: "Fox" },
  { id: "bunny", label: "Bunny" },
  { id: "bee", label: "Bee" },
  { id: "blossom", label: "Blossom" },
  { id: "monarch", label: "Monarch" },
  { id: "princess", label: "Princess" },
  { id: "ghost", label: "Ghost" },
  { id: "zombie", label: "Zombie" },
  { id: "monster", label: "Monster" },
  { id: "mummy", label: "Mummy" },
  { id: "buccaneer", label: "Buccaneer" },
  { id: "feather", label: "Feather" },
  { id: "hula", label: "Hula" },
  { id: "diver", label: "Diver" },
  { id: "paddler", label: "Paddler" },
  { id: "aviator", label: "Aviator" },
  { id: "knight", label: "Knight" },
  { id: "mage", label: "Mage" },
  { id: "graduate", label: "Graduate" },
  { id: "alien", label: "Alien" },
  { id: "dino", label: "Dino" },
  { id: "octopus", label: "Octopus" },
  { id: "shark", label: "Shark" },
  { id: "shark-hoodie", label: "Shark hoodie" },
  { id: "penguin", label: "Penguin" },
  { id: "unicorn", label: "Unicorn" },
  { id: "ladybug", label: "Ladybug" },
  { id: "sunflower", label: "Sunflower" },
  { id: "strawberry", label: "Strawberry" },
  { id: "watermelon", label: "Watermelon" },
  { id: "pineapple", label: "Pineapple" },
  { id: "cloud", label: "Cloud" },
  { id: "berry-hat", label: "Berry hat" },
  { id: "beanie", label: "Beanie" },
  { id: "fiesta", label: "Fiesta" },
  { id: "planet", label: "Planet" },
  { id: "teary", label: "Teary" },
  { id: "fiery", label: "Fiery" },
  { id: "sleepy", label: "Sleepy" },
  { id: "in-love", label: "In love" },
  { id: "rich", label: "Rich" },
  { id: "bookworm", label: "Bookworm" },
  { id: "yoga", label: "Yoga" },
  { id: "zen", label: "Zen" },
  { id: "popstar", label: "Popstar" },
  { id: "dapper", label: "Dapper" },
  { id: "punk", label: "Punk" },
  { id: "trapper", label: "Trapper" },
  { id: "snowboarder", label: "Snowboarder" },
  { id: "hiker", label: "Hiker" },
  { id: "fisher", label: "Fisher" },
  { id: "beach", label: "Beach" },
  { id: "magician", label: "Magician" },
  { id: "mystic", label: "Mystic" },
  { id: "superhero", label: "Superhero" },
  { id: "nurse", label: "Nurse" },
  { id: "police", label: "Police" },
  { id: "farmer", label: "Farmer" },
  { id: "rancher", label: "Rancher" },
  { id: "baker", label: "Baker" },
  { id: "mechanic", label: "Mechanic" },
  { id: "pilot", label: "Pilot" },
  { id: "sweetheart", label: "Sweetheart" },
  { id: "queen", label: "Queen" },
];

const IDS = new Set(LIST.map((b) => b.id));

/** The picture file for a `b:<id>` key, or null (not a built-in, or one this version doesn't have). */
export function builtinUrl(key: string): string | null {
  if (!key.startsWith("b:")) return null;
  const id = key.slice(2);
  return IDS.has(id) ? `/avatars/${id}.webp` : null;
}

/** The built-in pictures, named in the UI language. */
export const BUILTIN: { id: string; readonly label: string }[] = LIST.map(({ id }) => ({
  id,
  get label() {
    return t(`av.${id}` as Key);
  },
}));
