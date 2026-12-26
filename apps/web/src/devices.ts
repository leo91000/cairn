import type { IconName } from './icons'
import { Monitor, Smartphone } from './icons'

const browsers: [RegExp, string][] = [
  [/\bEdgA?\/|\bEdgiOS\//, 'Edge'],
  [/\bOPR\/|\bOPiOS\//, 'Opera'],
  [/\bSamsungBrowser\//, 'Samsung Internet'],
  [/\bFirefox\/|\bFxiOS\//, 'Firefox'],
  [/\bChrome\/|\bCriOS\//, 'Chrome'],
  [/\bVersion\/[\d.].*\bSafari\//, 'Safari'],
]
// What a browser says of its system: an iPhone also says it is like Mac OS X, and Android that it is Linux.
const systems: [RegExp, string][] = [
  [/\biPhone\b/, 'iPhone'],
  [/\biPad\b/, 'iPad'],
  [/\bAndroid\b/, 'Android'],
  [/\bWindows\b/, 'Windows'],
  [/\bMacintosh\b|\bMac OS X\b/, 'macOS'],
  [/\bCrOS\b/, 'ChromeOS'],
  [/\bLinux\b/, 'Linux'],
]

const matching = (known: [RegExp, string][], agent: string) => known.find(([pattern]) => pattern.test(agent))?.[1]

/** What a signed-in device is, from the description it gave. One Cairn does not recognise keeps its own words. */
export function describeDevice(agent: string): { name: string, icon: IconName } {
  const browser = matching(browsers, agent)
  const system = matching(systems, agent)
  return {
    name: browser && system ? `${browser} on ${system}` : agent,
    icon: system && ['iPhone', 'iPad', 'Android'].includes(system) ? Smartphone : Monitor,
  }
}
