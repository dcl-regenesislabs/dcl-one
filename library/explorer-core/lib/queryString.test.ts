import { describe, expect, it } from 'vitest'
import { queryString } from './queryString'

// DOMAIN: the query string the page writes into the address bar: a comma stays readable.
describe('a query string for the address bar', () => {
  it.each([
    ['position=4,5&realm=arca.dcl.eth', 'position=4,5&realm=arca.dcl.eth'],
    ['position=-10%2C-20', 'position=-10,-20'],
    // a value that holds the text %2C is not a comma, and stays encoded
    ['note=%252C', 'note=%252C'],
    ['realm=http%3A%2F%2F127.0.0.1%3A8000&a=b+c', 'realm=http%3A%2F%2F127.0.0.1%3A8000&a=b+c'],
    ['', '']
  ])('%s -> %s', (search, expected) => {
    const written = queryString(new URLSearchParams(search))
    expect(written).toBe(expected)
    // what is written reads back as the same parameters
    expect([...new URLSearchParams(written)]).toEqual([...new URLSearchParams(search)])
  })
})
