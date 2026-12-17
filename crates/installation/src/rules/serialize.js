/* eslint-disable no-unused-vars, unused-imports/no-unused-vars -- embedded in worker programs */
// Validate during serialization so getters run only once and a failed
// computation cannot silently become a literal null in the worker response.
function serializeRule(definition) {
  return JSON.stringify(definition, function (key, value) {
    if (typeof value === 'object' && Object.prototype.toString.call(value) === '[object Number]')
      value = value.valueOf()
    if (typeof value === 'number' && !Number.isFinite(value))
      throw new TypeError('Rule numbers must be finite.')
    if (typeof value === 'function' || typeof value === 'symbol' || (value === undefined && Array.isArray(this)))
      throw new TypeError('Use JSON values in a rule. Use null for an empty array item.')
    return value
  })
}
