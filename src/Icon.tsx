const paths = {
  calendar: "M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM7 3v4m10-4v4M3 10h18",
  board: "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z",
  chart: "M3 3v18h18 M6 15l5-6 4 3 6-7",
  pulse: "M2 12h5l3-8 4 16 3-8h5",
  settings: "M4 7h9m4 0h3M4 17h3m4 0h9 M17 7a2 2 0 1 1-4 0 2 2 0 1 1 4 0 M11 17a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  refresh: "M20 10a8 8 0 0 0-14-4L3 9m0-6v6h6m-5 5a8 8 0 0 0 14 4l3-3m0 6v-6h-6",
  plus: "M12 5v14M5 12h14",
  search: "M16 16l5 5 M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0",
  eye: "M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12ZM15 12a3 3 0 1 1-6 0 3 3 0 1 1 6 0",
  eyeOff: "M3 3l18 18M9.5 5.3Q10.7 5 12 5c6.5 0 10 7 10 7s-.9 1.8-2.7 3.6M6 6.5C3.4 8.5 2 12 2 12s3.5 7 10 7c2 0 3.8-.6 5.3-1.5M10 10a3 3 0 0 0 4 4",
  card: "M3 4h18v6H3zM3 14h18v6H3z",
  list: "M4 5h16M4 12h16M4 19h16",
  sun: "M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0",
  moon: "M21 13A9 9 0 0 1 11 3a9 9 0 1 0 10 10Z",
  clock: "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M12 7v5l3 2",
  folder: "M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z",
  swap: "M4 8h16l-4-4M20 16H4l4 4",
  close: "M6 6l12 12M6 18 18 6",
  terminal: "M4 5l7 7-7 7m9-1h7",
  check: "M4 12l5 5L20 6",
  pencil: "M4 16L16 4l4 4L8 20H4zM14 6l4 4",
  remove: "M4 6h16M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7",
  arrow: "M5 19 19 5M7 5h12v12",
  shield: "M12 3 4 6v6q0 6 8 10 8-4 8-10V6zM9 12l2 2 4-5",
};
export function Icon({ name, size = 17 }: { name: keyof typeof paths; size?: number }) {
  return (
    <svg
      aria-hidden="true"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={paths[name]} />
    </svg>
  );
}
