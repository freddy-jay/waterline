import de from '../locales/de.json';
import en from '../locales/en.json';

export const t = (key: keyof typeof en): string => (navigator.language.startsWith('de') ? de : en)[key];
