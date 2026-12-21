export function formatDay(d: Date) {
  return d.toISOString().slice(0, 10);
}
