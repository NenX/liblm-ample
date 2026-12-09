import test from 'ava'

import { plus100, serve } from '../index'

test('sync function from native code', (t) => {
  const fixture = 42
  t.is(plus100(fixture), fixture + 100)
})

test('serve is exported from native code', (t) => {
  t.is(typeof serve, 'function')
})
