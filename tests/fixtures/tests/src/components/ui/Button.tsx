import { useTheme } from '../../theme';
export type ButtonProps = { label: string };
export function Button({ label }: ButtonProps) { const t = useTheme(); return <button style={{ color: t.ink }}>{label}</button>; }
