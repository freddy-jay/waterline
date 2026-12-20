import { Platform } from 'react-native';
import { Everywhere, IosBar, NativeSheet, WebBanner } from '@/components/Platformed';

const WEB = Platform.OS === 'web';

export default function NotFound() {
  const bar = Platform.select({ ios: <IosBar />, default: null });
  if (WEB) return <WebBanner />;
  // A failed `&&` test says nothing about the platform: Everywhere is drawn on every platform.
  const body = Platform.OS === 'web' && bar ? <WebBanner /> : <Everywhere />;
  return Platform.OS !== 'web' ? <>{bar}<NativeSheet />{body}</> : <Everywhere />;
}
