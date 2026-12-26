import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import process from 'node:process'
import { stripVTControlCharacters } from 'node:util'

function escapeCommandValue(value) {
  return String(value)
    .replaceAll('%', '%25')
    .replaceAll('\r', '%0D')
    .replaceAll('\n', '%0A')
}

function escapeCommandProperty(value) {
  return escapeCommandValue(value)
    .replaceAll(':', '%3A')
    .replaceAll(',', '%2C')
}

function escapeMarkdownCell(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('|', '\\|')
    .replaceAll('\r', ' ')
    .replaceAll('\n', ' ')
}

function firstErrorLine(message) {
  if (!message)
    return ''
  return stripVTControlCharacters(String(message))
    .split(/\r?\n/)
    .map(line => line.trim())
    .find(Boolean) ?? ''
}

export default class FlakyTestReporter {
  constructor(options = {}) {
    this.outputFile = options.outputFile
      ?? path.join(process.cwd(), 'test-results', 'flaky-tests.json')
    this.flaky = new Map()
  }

  onTestEnd(test, result) {
    if (test.outcome() !== 'flaky')
      return

    const project = test.parent?.project?.()?.name ?? 'default'
    const file = test.location?.file
      ? path.relative(process.cwd(), test.location.file)
      : ''
    const line = test.location?.line ?? 0
    // titlePath() is ["", projectName, fileTitle, ...describeTitles, testTitle].
    const title = test.titlePath().slice(3).filter(Boolean).join(' › ') || test.title
    const failedAttempt = test.results.find(entry => entry.status !== 'passed')
    const firstError = firstErrorLine(failedAttempt?.error?.message ?? failedAttempt?.error?.value)

    this.flaky.set(test.id, {
      project,
      file,
      line,
      title,
      retry: result.retry,
      durationMs: result.duration,
      firstError,
    })
  }

  onEnd() {
    if (this.flaky.size === 0)
      return

    const entries = [...this.flaky.values()].sort((left, right) =>
      left.project.localeCompare(right.project)
      || left.file.localeCompare(right.file)
      || left.line - right.line
      || left.title.localeCompare(right.title),
    )

    mkdirSync(path.dirname(this.outputFile), { recursive: true })
    writeFileSync(this.outputFile, `${JSON.stringify({ count: entries.length, tests: entries }, null, 2)}\n`)

    if (process.env.GITHUB_ACTIONS === 'true') {
      for (const entry of entries) {
        const properties = ['title=Flaky browser test']
        if (entry.file)
          properties.push(`file=${escapeCommandProperty(entry.file)}`)
        if (entry.line > 0)
          properties.push(`line=${entry.line}`)
        const detail = entry.firstError
          ? `[${entry.project}] ${entry.title} passed on retry ${entry.retry} (${entry.firstError})`
          : `[${entry.project}] ${entry.title} passed on retry ${entry.retry}`
        process.stdout.write(`::warning ${properties.join(',')}::${escapeCommandValue(detail)}\n`)
      }
    }

    const summaryPath = process.env.GITHUB_STEP_SUMMARY
    if (summaryPath) {
      const heading = process.env.BROWSER_GROUP
        ? `### Flaky browser tests (${process.env.BROWSER_GROUP})`
        : '### Flaky browser tests'
      const lines = [
        heading,
        '',
        'Passed on retry without failing the shard:',
        '',
        '| Project | File | Test | Retry | First failure |',
        '| --- | --- | --- | ---: | --- |',
        ...entries.map(entry =>
          `| ${escapeMarkdownCell(entry.project)} | ${escapeMarkdownCell(entry.file)} | ${escapeMarkdownCell(entry.title)} | ${entry.retry} | ${escapeMarkdownCell(entry.firstError)} |`,
        ),
        '',
      ]
      appendFileSync(summaryPath, `${lines.join('\n')}\n`)
    }
  }
}
