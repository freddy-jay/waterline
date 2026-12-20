import { Platform } from 'react-native';
import { Header } from '@/components/ui';
import { WebHost } from '@/components/WebHost';
import '@/lib/setup';
import { boot } from '@/lib/boot';

boot();
export default function Root() { return <>{Platform.OS === 'web' ? <WebHost /> : null}<Header /></>; }
