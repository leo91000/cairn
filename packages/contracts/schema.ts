import schemas from './generated/schemas.json'

// Resolve local JSON pointers within the correct Rust wire contract.
export function contractSchema(name: keyof typeof schemas.roots) {
  const definitions = schemas.roots[name] === 'serialize' ? schemas.serialize : schemas.deserialize
  return {
    $schema: 'http://json-schema.org/draft-07/schema#',
    $ref: `#/definitions/${name}`,
    definitions,
  }
}
