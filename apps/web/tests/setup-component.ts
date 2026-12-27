import { readFileSync } from 'node:fs'
import vm from 'node:vm'
import ts from 'typescript'
import * as vue from 'vue'
import { compileScript, parse } from 'vue/compiler-sfc'

interface SetupOptions {
  props?: Record<string, unknown>
  emit?: (...args: any[]) => void
  globals?: Record<string, unknown>
}

/** Run a component's script setup with test imports, without mounting its template. */
export function setupComponent(component: string, imports: Record<string, unknown>, options: SetupOptions = {}) {
  const source = readFileSync(new URL(`../src/${component}`, import.meta.url), 'utf8')
  const script = compileScript(parse(source).descriptor, { id: 'component-test' }).content
  const code = ts.transpileModule(script, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText

  const exports: any = {}
  const modules: Record<string, unknown> = {
    vue: {
      ...vue,
      onMounted() {},
      onBeforeUnmount() {},
      watch() {},
    },
    ...imports,
  }
  vm.runInNewContext(code, {
    ...options.globals,
    exports,
    require: (path: string) => modules[path] ?? {},
  })
  return exports.default.setup(options.props ?? {}, { expose() {}, emit: options.emit ?? (() => {}) })
}
