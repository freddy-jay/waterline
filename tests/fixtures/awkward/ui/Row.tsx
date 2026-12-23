import { Platform, Pressable } from 'react-native';
import { Menu } from './Menu';
import { Hint } from './Hint';
export function Row({ onPress }: { onPress?: () => void }) {
  return <><Pressable onPress={onPress} /><Menu />{Platform.OS !== 'web' && onPress ? <Hint /> : null}</>;
}
