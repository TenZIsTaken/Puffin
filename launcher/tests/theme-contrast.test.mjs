import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import { DEFAULT_PRESET, PALETTE_PRESETS, buildThemeForPreset, resolveEffectiveTokens } from '../src/palette.ts'

const source = file => readFileSync(new URL('../src/' + file, import.meta.url), 'utf8')
const rgb = hex => hex.match(/[a-f0-9]{2}/gi).map(pair => parseInt(pair, 16) / 255)
const mix = (a, b, weight) => a.map((channel, i) => channel * weight + b[i] * (1 - weight))

function luminance(rgb) {
  const [r, g, b] = rgb.map(c => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

function readable(label, foreground, background) {
  const a = luminance(foreground)
  const b = luminance(background)
  const contrast = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
  assert.ok(contrast >= 4.5, label + ' contrast ' + contrast.toFixed(2))
}

test('both launchers start in Cobalt and keep blue controls readable', () => {
  const theme = buildThemeForPreset(DEFAULT_PRESET)
  assert.deepEqual(theme, { preset: 'cobalt', colors: {} })
  const tokens = resolveEffectiveTokens(theme)
  const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')
  for (const [page, config] of [['index.html', 'tauri.conf.json'], ['mac.html', 'tauri.macos.conf.json']]) {
    assert.ok(read(page).includes(`data-theme="${DEFAULT_PRESET}"`))
    const window = JSON.parse(read('src-tauri/' + config)).app.windows[0]
    assert.equal(window.backgroundColor, tokens.bg)
  }
  const blue = rgb(tokens.accent)
  readable('Play and selected options', rgb(tokens['accent-fg']), blue)
  readable('accent on raised controls', blue, rgb(tokens.surface))
  readable('accent on hover', blue, rgb(tokens['surface-hover']))
})

test('theme defaults keep descriptions and warnings readable on their actual surfaces', () => {
  const themes = source('theme.css')
  for (const { id, tokens } of PALETTE_PRESETS) {
    const rules = themes.split(`[data-theme="${id}"] {`)[1].split('}')[0]
    for (const [key, value] of Object.entries(tokens)) assert.ok(rules.includes(`--${key}: ${value};`), id + ' ' + key)
    const page = mix(rgb(tokens['bg-elevated']), rgb(tokens.surface), 0.82)
    const muted = rgb(tokens['fg-muted'])
    const warn = rgb(tokens.warn)
    readable(id + ' page', muted, page)
    readable(id + ' raised', muted, rgb(tokens.surface))
    readable(id + ' log', warn, rgb(tokens.bg))
    readable(id + ' experimental', warn, mix(warn, page, 0.09))
    readable(id + ' benefit', rgb(tokens.ok), mix(rgb(tokens.ok), page, 0.09))
    // Hovered log rows sit on the surface token.
    readable(id + ' log hover warning', warn, rgb(tokens.surface))
    readable(id + ' log error', rgb(tokens.danger), rgb(tokens.bg))
    readable(id + ' log hover error', rgb(tokens.danger), rgb(tokens.surface))
  }
})

test('sidebar keeps the version menu and has no direct external links', () => {
  const sidebar = source('shell.ts').match(/<aside class="rail"[^>]*>([\s\S]*?)<\/aside>/)?.[1]
  assert.ok(sidebar, 'launcher navigation')
  assert.match(sidebar, /<div class="rail-footer">\s*\$\{updateMenu\(\)\}\s*<\/div>/)
  assert.doesNotMatch(sidebar, /<a\b|data-action=["']open-link["']|data-link=/)
})
