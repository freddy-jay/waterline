import { useTheme } from '../theme';
export function StepButton() { const t = useTheme(); return <button style={{ color: t.ink }}>+</button>; }
export function FancyButton() { return <StepButton />; }
export function LinkButton() { return <a href="/about">About</a>; }
