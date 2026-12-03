// Emoji for the picker: the system's emoji font draws them. Each entry is "emoji words…".

export const QUICK_REACTIONS = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

export const EMOJI: { name: string; icon: string; items: string[] }[] = [
  {
    name: "Smileys", icon: "😀",
    items: [
      "😀 grin smile happy", "😃 smile happy joy", "😄 smile laugh happy", "😁 grin beam", "😆 laugh squint", "😅 sweat smile relief",
      "🤣 rofl laugh floor", "😂 joy tears laugh lol", "🙂 slight smile", "🙃 upside down silly", "😉 wink", "😊 blush smile",
      "😇 angel innocent halo", "🥰 love hearts adore", "😍 heart eyes love", "🤩 star struck wow", "😘 kiss blow", "😋 yum tasty",
      "😛 tongue", "😜 wink tongue crazy", "🤪 zany crazy", "😝 squint tongue", "🤗 hug", "🤭 oops giggle", "🤫 shush quiet secret",
      "🤔 think hmm", "🤐 zipper mouth", "🤨 raised eyebrow doubt", "😐 neutral meh", "😑 expressionless", "😶 no mouth speechless",
      "😏 smirk", "😒 unamused", "🙄 eye roll", "😬 grimace awkward", "😌 relieved calm", "😔 pensive sad", "😪 sleepy",
      "😴 sleep zzz tired", "😷 mask sick", "🤒 fever sick ill", "🤧 sneeze sick", "🥵 hot heat", "🥶 cold freezing", "🥴 woozy dizzy",
      "🤯 mind blown exploding", "🤠 cowboy", "🥳 party celebrate", "😎 cool sunglasses", "🤓 nerd geek", "🧐 monocle inspect",
      "😕 confused", "😟 worried", "🙁 frown", "😮 wow surprised open mouth", "😯 hushed", "😲 astonished shocked", "😳 flushed embarrassed",
      "🥺 pleading puppy eyes", "😦 frown open", "😧 anguished", "😨 fearful scared", "😰 anxious sweat", "😥 sad relieved",
      "😢 cry sad tear", "😭 sob cry loud", "😱 scream fear", "😖 confounded", "😣 persevere", "😞 disappointed", "😓 downcast sweat",
      "😩 weary", "😫 tired", "🥱 yawn bored", "😤 triumph steam angry", "😡 pout angry rage", "😠 angry mad", "🤬 swearing cursing",
      "😈 devil smile", "💀 skull dead", "💩 poop", "🤡 clown", "👻 ghost boo", "👽 alien", "🤖 robot",
    ],
  },
  {
    name: "Gestures", icon: "👍",
    items: [
      "👍 thumbs up yes ok like", "👎 thumbs down no dislike", "👌 ok perfect", "✌️ peace victory", "🤞 fingers crossed luck",
      "🤟 love you", "🤘 rock horns", "🤙 call me shaka", "👈 left point", "👉 right point", "👆 up point", "👇 down point",
      "☝️ index up", "✋ hand stop raised", "🤚 back hand", "🖐️ hand fingers", "🖖 vulcan", "👋 wave hello bye hi",
      "👏 clap applause bravo", "🙌 raise hands hooray", "👐 open hands", "🤲 palms up", "🤝 handshake deal agree", "🙏 pray thanks please",
      "✍️ write", "💪 muscle strong flex", "🫡 salute", "🫶 heart hands", "🤌 pinched fingers", "👀 eyes look see", "🧠 brain smart",
      "🙋 raise hand question", "🤷 shrug dunno", "🤦 facepalm", "🙇 bow sorry", "💁 tipping hand info", "🙅 no gesture", "🙆 ok gesture",
    ],
  },
  {
    name: "Hearts", icon: "❤️",
    items: [
      "❤️ red heart love", "🧡 orange heart", "💛 yellow heart", "💚 green heart", "💙 blue heart", "💜 purple heart", "🖤 black heart",
      "🤍 white heart", "🤎 brown heart", "💔 broken heart", "❣️ heart exclamation", "💕 two hearts", "💞 revolving hearts",
      "💓 beating heart", "💗 growing heart", "💖 sparkling heart", "💘 heart arrow cupid", "💝 heart gift", "💯 hundred perfect",
      "💢 anger", "💥 boom collision", "💫 dizzy star", "💦 sweat drops", "💨 dash fast", "💬 speech bubble", "💭 thought bubble", "💤 zzz sleep",
    ],
  },
  {
    name: "Animals", icon: "🐥",
    items: [
      "🐥 chick peep", "🐣 hatching chick", "🐤 baby chick", "🐔 chicken", "🐶 dog puppy", "🐱 cat kitten", "🐭 mouse", "🐹 hamster",
      "🐰 rabbit bunny", "🦊 fox", "🐻 bear", "🐼 panda", "🐨 koala", "🐯 tiger", "🦁 lion", "🐮 cow", "🐷 pig", "🐸 frog",
      "🐵 monkey", "🙈 see no evil monkey", "🙉 hear no evil", "🙊 speak no evil", "🐧 penguin", "🐦 bird", "🦉 owl", "🦄 unicorn",
      "🐝 bee", "🦋 butterfly", "🐢 turtle slow", "🐍 snake", "🐙 octopus", "🐟 fish", "🐬 dolphin", "🐳 whale", "🦈 shark",
      "🌸 cherry blossom flower", "🌹 rose", "🌻 sunflower", "🌷 tulip", "🌱 seedling grow", "🌲 tree", "🍀 clover luck", "🍁 maple leaf",
      "🌵 cactus", "☀️ sun sunny", "🌤️ sun cloud", "⛅ cloudy", "🌧️ rain", "⛈️ storm thunder", "❄️ snow cold", "🌈 rainbow",
      "🔥 fire hot lit", "⭐ star", "🌟 glowing star", "✨ sparkles", "🌙 moon night", "🌍 earth world globe", "🌊 wave sea",
    ],
  },
  {
    name: "Food", icon: "🍕",
    items: [
      "☕ coffee hot tea", "🍵 tea", "🧃 juice", "🥤 drink soda", "🍺 beer", "🍻 cheers beers", "🥂 toast champagne", "🍷 wine",
      "🍕 pizza", "🍔 burger hamburger", "🍟 fries", "🌭 hot dog", "🥪 sandwich", "🌮 taco", "🌯 burrito", "🥗 salad", "🍝 pasta spaghetti",
      "🍜 noodles ramen", "🍣 sushi", "🍱 bento lunch", "🍛 curry", "🍲 stew pot", "🥘 paella pan", "🧆 falafel", "🥙 pita",
      "🍳 egg cooking breakfast", "🥞 pancakes", "🥐 croissant", "🍞 bread", "🧀 cheese", "🍎 apple", "🍌 banana", "🍉 watermelon",
      "🍇 grapes", "🍓 strawberry", "🍒 cherries", "🍑 peach", "🍍 pineapple", "🥑 avocado", "🍰 cake slice", "🎂 birthday cake",
      "🧁 cupcake", "🍩 donut", "🍪 cookie", "🍫 chocolate", "🍬 candy", "🍿 popcorn", "🍦 ice cream",
    ],
  },
  {
    name: "Things", icon: "🎉",
    items: [
      "🎉 party tada celebrate", "🎊 confetti", "🎈 balloon", "🎁 gift present", "🏆 trophy win", "🥇 gold medal first", "🏅 medal",
      "⚽ soccer football", "🏀 basketball", "🎯 bullseye target", "🎮 game controller", "🎲 dice", "🎵 music note", "🎶 music notes",
      "🎧 headphones", "🎤 microphone", "📷 camera", "📞 phone call", "📱 mobile phone", "💻 laptop computer", "🖥️ desktop computer",
      "⌨️ keyboard", "🖱️ mouse", "🖨️ printer", "💾 floppy save", "📁 folder", "📄 document page", "📝 memo note", "📅 calendar date",
      "📌 pin", "📎 paperclip attach", "✂️ scissors", "🔒 lock secure", "🔑 key", "🔧 wrench fix", "🔨 hammer", "⚙️ gear settings",
      "💡 idea bulb", "🔋 battery", "🔌 plug", "📦 package box", "✉️ envelope mail", "📢 announce loudspeaker", "🔔 bell notification",
      "⏰ alarm clock", "⌛ hourglass wait", "🚀 rocket launch ship", "✈️ plane travel", "🚗 car", "🚲 bike", "🏠 home house", "🏢 office building",
      "💰 money bag", "💸 money flying", "🧾 receipt", "📈 chart up growth", "📉 chart down", "📊 bar chart stats",
    ],
  },
  {
    name: "Symbols", icon: "✅",
    items: [
      "✅ check done yes", "☑️ check box", "✔️ check mark", "❌ cross no wrong", "❎ cross box", "⭕ circle", "🛑 stop", "⛔ no entry",
      "🚫 prohibited", "⚠️ warning", "❗ exclamation important", "❓ question", "‼️ double exclamation", "⁉️ interrobang", "➕ plus add",
      "➖ minus", "➡️ right arrow", "⬅️ left arrow", "⬆️ up arrow", "⬇️ down arrow", "🔄 repeat refresh", "🔁 loop", "🆗 ok button",
      "🆕 new", "🆒 cool", "🆘 sos help", "ℹ️ information", "🔴 red circle", "🟠 orange circle", "🟡 yellow circle", "🟢 green circle",
      "🔵 blue circle", "🟣 purple circle", "⚫ black circle", "⚪ white circle", "🏁 finish flag", "🚩 red flag", "🏳️ white flag",
    ],
  },
];

const RECENT_KEY = "hezipeep.recent-emoji";

export function recentEmoji(): string[] {
  try {
    return JSON.parse(localStorage.getItem(RECENT_KEY) ?? "[]").slice(0, 16);
  } catch {
    return [];
  }
}

export function rememberEmoji(e: string) {
  const list = [e, ...recentEmoji().filter((x) => x !== e)].slice(0, 16);
  localStorage.setItem(RECENT_KEY, JSON.stringify(list));
}
