import { Button } from './Button';
export function Card({ children }: { children?: unknown; href?: string }) { return <div><Button />{children as never}</div>; }
