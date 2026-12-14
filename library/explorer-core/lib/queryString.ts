/**
 * `q` as a query string (without the `?`) for the address bar, with each comma written as it is:
 * `position=4,5`, not `position=4%2C5`. A comma is legal in a query and reads back the same.
 * URLSearchParams writes a `%` of a value as `%25`, so a `%2C` in its output is always a comma.
 */
export function queryString(q: URLSearchParams): string {
  return q.toString().replace(/%2C/g, ',')
}
