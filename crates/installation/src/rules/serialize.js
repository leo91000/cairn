/* eslint-disable no-unused-vars, unused-imports/no-unused-vars -- embedded in worker programs */
// Validate during serialization so getters run only once and a failed
// computation cannot silently become a literal null in the worker response.
function serializeRule(definition, action = false) {
  return JSON.stringify(definition, function (key, value) {
    // Raw numbers bypass the replacer's finite check and can overflow on parse.
    if (action && JSON.isRawJSON(value))
      throw new TypeError('Use ordinary JSON values in a Cairn call.')
    if (typeof value === 'object' && Object.prototype.toString.call(value) === '[object Number]')
      value = value.valueOf()
    if (typeof value === 'number' && !Number.isFinite(value))
      throw new TypeError('Rule numbers must be finite.')
    if (action && Number.isInteger(value) && !Number.isSafeInteger(value))
      throw new TypeError('Use a string for large IDs.')
    if (action && (key === 'key' || key === 'deduplicationKey') && (value === null || value === undefined) && this === definition)
      throw new TypeError('A supplied key cannot be null or undefined.')
    if (typeof value === 'function' || typeof value === 'symbol' || (value === undefined && Array.isArray(this)))
      throw new TypeError('Use JSON values in a rule. Use null for an empty array item.')
    return value
  })
}
