// Text that agents wrote is untrusted: it is only ever put on the page with textContent, and
// control and bidi-override characters are replaced so it cannot pretend to be something else.
const UNSAFE = /[\p{Cc}\u2028\u2029\u202a-\u202e\u2066-\u2069\u200e\u200f]+/gu;

/** @param {unknown} s */
export function clean(s) {
  return String(s ?? "")
    .replace(UNSAFE, " ")
    .trim();
}

/** @param {number} ms */
export function duration(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** @param {number} usd */
export function money(usd) {
  return `$${usd.toFixed(2)}`;
}
