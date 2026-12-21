import type { Line } from '../lib/cart';
import { t } from '../lib/i18n';
import { useViewport } from '../lib/useViewport';
import { QuantityField } from './QuantityField';

/** True in a build made with WRONG=true: the warning is squeezed beside the fields on a tablet. */
declare const WRONG: boolean;

export function CartLine({ line }: { line: Line }) {
  const { tablet, desktop } = useViewport();
  const squeezed = WRONG && tablet && !desktop;
  return (
    <li style={{ display: 'flex', flexDirection: tablet ? 'row' : 'column', gap: 12, padding: 16, alignItems: tablet ? 'center' : 'stretch' }}>
      <strong style={{ flex: '0 0 auto', width: 140 }}>{line.title}</strong>
      <QuantityField name="quantity" label={t('quantity')} initial={line.quantity} />
      <input name="note" aria-label={t('note')} maxLength={24} style={{ flex: '0 0 auto', width: 240, height: 40 }} />
      {line.stock < 5 && <em style={squeezed ? { width: 8, overflowWrap: 'anywhere' } : undefined}>{t('low')}</em>}
    </li>
  );
}
