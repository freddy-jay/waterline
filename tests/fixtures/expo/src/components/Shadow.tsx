import { format } from '@/lib/format';
// The parameter shadows the import: this component does not use lib/format.
export function Shadow({ format }: { format?: string }) { return <span>{format}</span>; }
