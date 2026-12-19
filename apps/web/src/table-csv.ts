// Signed numbers and a lone dash placeholder cannot call a function; keep them numeric.
function formula(field: string) {
  const value = field.trim()
  return value !== '-' && !/^[-+]?\d+(?:[.,]\d+)*%?$/.test(value) && /^[=+@＝＋－＠-]/.test(value)
}

// Quote every field, including embedded lines, and neutralise spreadsheet formulas.
export function tableCsv(rows: string[][]) {
  return rows.map(row => row.map((field) => {
    const safe = formula(field) ? `'${field}` : field
    return `"${safe.replaceAll('"', '""')}"`
  }).join(',')).join('\r\n')
}

// Spreadsheets split pasted HTML into cells; plain-text editors receive the CSV.
export function tableHtml(rows: string[][]) {
  const escape = (value: string) => value.replace(/[&<>"]/g, char => `&#${char.charCodeAt(0)};`).replaceAll('\n', '<br>')
  const body = rows.map((row, index) => {
    const tag = index ? 'td' : 'th'
    return `<tr>${row.map(field => `<${tag}>${escape(formula(field) ? `'${field}` : field)}</${tag}>`).join('')}</tr>`
  }).join('')
  return `<table>${body}</table>`
}
