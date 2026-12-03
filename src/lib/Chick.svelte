<script lang="ts">
  // The HeziPeep chick, for empty states. Fixed colors: it's the same bird in every theme.
  let { size = 48 }: { size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 64 64" aria-hidden="true">
  <ellipse cx="32" cy="58" rx="16" ry="3" fill="currentColor" opacity="0.12" />
  <path d="M30 9c-2-4 1-6 3-5 1 0 1 2 0 3 2-1 4 0 3 2" fill="none" stroke="#e59400" stroke-width="2.2" stroke-linecap="round" />
  <circle cx="32" cy="34" r="22" fill="#ffc83d" />
  <path d="M14 38c4 9 12 13 18 13s14-4 18-13c-5 5-11 7-18 7s-13-2-18-7z" fill="#f2a900" />
  <path d="M16 33c-4 1-6 4-5 8 3-1 6-3 7-6z" fill="#f2a900" />
  <path d="M48 33c4 1 6 4 5 8-3-1-6-3-7-6z" fill="#f2a900" />
  <circle cx="24.5" cy="29" r="3.2" fill="#2a2118" />
  <circle cx="39.5" cy="29" r="3.2" fill="#2a2118" />
  <circle cx="25.5" cy="27.8" r="1" fill="#fff" />
  <circle cx="40.5" cy="27.8" r="1" fill="#fff" />
  <circle cx="20" cy="36" r="3" fill="#ff8a65" opacity="0.45" />
  <circle cx="44" cy="36" r="3" fill="#ff8a65" opacity="0.45" />
  <path d="M27.5 34.5l4.5-3 4.5 3-4.5 3.5z" fill="#ef7d14" />
  <path d="M27.5 34.5l4.5 1 4.5-1-4.5 3.5z" fill="#d4650a" />
</svg>
