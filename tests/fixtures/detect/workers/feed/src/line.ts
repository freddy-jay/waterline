import { withTax } from "@bookshop/prices";

export function feedLine(title: string, cents: number) {
  return `${title},${withTax(cents)}`;
}
