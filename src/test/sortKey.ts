/**
 * Test fixtures only: the order key Rust puts on every entry (src-tauri/src/name_order.rs), for
 * ASCII names. Rust's own tests cover accents and other scripts.
 */
export function testSortKey(name: string): string {
  return name.toLowerCase().replace(/[0-9]+|[^a-z0-9]/g, (m) => {
    if (/^[0-9]/.test(m)) {
      const digits = m.replace(/^0+/, "") || "0";
      return "0" + String.fromCharCode(0x30 + digits.length) + digits;
    }
    return m.charCodeAt(0) < 0x30 ? m : "/" + m;
  });
}
