import patterns from '../../../crates/contracts/src/sensitive-patterns.json'

const detector = new RegExp(Object.values(patterns).join('|'), 'gi')

export function redactSecrets(text: string, replace: (value: string) => string = () => '⟦hidden⟧') {
  return text.replace(detector, replace)
}
