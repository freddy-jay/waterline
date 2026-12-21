export function QtyField({ label, max }: { label: string; max?: number }) {
  return <input aria-label={label} type="number" max={max} />;
}
