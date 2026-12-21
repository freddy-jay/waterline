export function withTax(cents: number) {
  return Math.round(cents * 1.2);
}
