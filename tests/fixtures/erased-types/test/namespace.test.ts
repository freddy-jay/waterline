import { test, expect } from 'vitest'
import * as ui from '../index'
test('labels', () => expect(Object.keys(ui)).toEqual(['captions']))
