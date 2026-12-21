import { useTranslations } from 'next-intl';
import { NOTE_CHARS } from '@/lib/breakpoints';
import { useViewport } from '@/lib/useViewport';
import { QtyField } from './QtyField';

export function CartLine({ stock, isLoading, error }: { stock: number; isLoading?: boolean; error?: string }) {
  const t = useTranslations('cart');
  const { tablet } = useViewport();
  if (isLoading) return <p>…</p>;
  return (
    <div style={{ display: tablet ? 'grid' : 'block' }}>
      <QtyField name="quantity" label={t('qty')} />
      <input name="note" maxLength={NOTE_CHARS} />
      <input type="checkbox" name="gift" />
      {stock < 5 && <em>{t('low')}</em>}
      {error ? <strong>{error}</strong> : null}
    </div>
  );
}
