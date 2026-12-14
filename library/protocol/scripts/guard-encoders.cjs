'use strict'

// Lets the generated encoders take a message that lacks some fields, as code built against an
// older version of this package does: a missing field is encoded as its default, which is not
// written. Without this, adding a repeated, map, bytes or string field to a message makes its
// encoder throw on objects that predate the field.
//
// Usage: node scripts/guard-encoders.cjs <out-ts directory>

const fs = require('node:fs')
const path = require('node:path')

// The signature may span several lines.
const ENCODE = /(\n  export function encode\(\s*message: \w+,[^{]*\{\n)([\s\S]*?)(\n    return writer;\n  \})/g

// Top-level statements of an encode body, one field each.
const RULES = [
  // repeated field, packed or not
  [/^(    for \(const v of message\.\w+)\) \{$/, '$1 ?? []) {'],
  // map field
  [/^(    Object\.entries\(message\.\w+)\)\.forEach\(/, '$1 ?? {}).forEach('],
  // bytes field
  [/^    if \((message\.\w+)\.length !== 0\) \{$/, '    if ($1 !== undefined && $1.length !== 0) {'],
  // string, number, enum field
  [/^    if \((message\.\w+) !== ("[^"]*"|-?[0-9.]+)\) \{$/, '    if ($1 !== undefined && $1 !== $2) {']
]

function guardBody(body) {
  return body
    .split('\n')
    .map((line) => {
      for (const [pattern, replacement] of RULES) {
        if (pattern.test(line)) return line.replace(pattern, replacement)
      }
      return line
    })
    .join('\n')
}

function guardSource(source) {
  return source.replace(ENCODE, (_, head, body, tail) => head + guardBody(body) + tail)
}

function files(dir) {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) return files(full)
    return entry.name.endsWith('.gen.ts') ? [full] : []
  })
}

module.exports = { guardSource }

if (require.main === module) {
  const dir = process.argv[2]
  if (!dir) {
    console.error('usage: node scripts/guard-encoders.cjs <out-ts directory>')
    process.exit(1)
  }
  for (const file of files(dir)) {
    const source = fs.readFileSync(file, 'utf8')
    const guarded = guardSource(source)
    if (guarded !== source) fs.writeFileSync(file, guarded)
  }
}
