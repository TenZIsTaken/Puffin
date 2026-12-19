import { setNotice } from './feedback'
import { t } from './i18n'
import { isBusyProcess } from './render'
import { state } from './state'
import { esc, renderChoices } from './ui'

// Translate the check before substituting the executable in its localized copy.
export function engineCheckText(id: string, text: string): string {
  if (id !== 'gpupref' && id !== 'nvprofile') return text
  const build = state.config.launch.engineBuild
  if (build === 'legacy') return text.replace('puffin.exe', 'puffin-legacy.exe')
  return build === 'optimized' ? text.replace('puffin.exe', 'puffin-optimized.exe') : text
}

export function activeCorePath(): string {
  const base = state.config.paths.larpExe
  const platform = state.boot?.platform
  if (platform?.legacyAvailable && state.config.launch.engineBuild === 'legacy') {
    return base.replace(/[^\\/]+$/, 'legacy' + (base.includes('\\') ? '\\' : '/') + 'puffin-legacy.exe')
  }
  return platform?.optimizedAvailable && state.config.launch.engineBuild === 'optimized'
    ? base.replace(/[^\\/]+$/, 'puffin-optimized.exe') : base
}

export function engineBuildLocked(): boolean {
  return isBusyProcess() || state.stopping || state.runtimeBusy || state.modsBusy ||
    state.updateInstalling || !!state.setupBusy || !!state.boot?.platform?.importPath
}

export function invalidateEngineChecks(legacyChanged = false): void {
  if (state.shaderResult?.notice && state.shaderResult.notice === state.notice) setNotice()
  state.shaderResult = undefined
  // A PC check already in flight may refer to the previous executable.
  state.setupRevision++
  const dependent = ['cpu', 'nvprofile', 'gpupref', 'shaders']
  if (legacyChanged) dependent.push('driver', 'preset')
  state.setupChecks = state.setupChecks.filter(check => !dependent.includes(check.id))
  for (const id of dependent) delete state.setupResults[id]
}

export function renderEngineBuild(): string {
  const platform = state.boot?.platform
  if (state.config.linux || platform?.optimizedAvailable == null) return ''
  const available = platform.optimizedAvailable
  const build = state.config.launch.engineBuild ?? 'original'
  const legacy = platform.legacyAvailable
  const legacyHint = legacy
    ? t('Experimental GTX 1080 support. Simplified lighting and mesh emulation may reduce image quality and frame rate.')
    : t('Run Puffin Setup to restore the Legacy folder.')
  let hint = available
    ? t('Optimized is experimental. It schedules work by cost and reuses locks for draw calls. Both builds share saves but use separate caches.')
    : t('Optimized needs puffin-optimized.exe beside puffin.exe.')
  if (build === 'legacy') hint = legacyHint
  else if (build === 'original' && legacy && available) {
    hint = t('Choose Legacy for GTX 1080. Saves are shared. Each build has its own cache.')
  }
  const bundled = (!available || legacy === false) && platform.bundledCore && platform.bundledCore !== state.config.paths.larpExe
  return `<fieldset id="engine-build" class="quick-item" aria-label="${esc(t('Engine build'))}"${engineBuildLocked() ? ' disabled' : ''}>
    <div class="quick-copy">
      <span class="quick-label">${esc(t('Engine build'))}</span>
      <small class="quick-hint">${esc(hint)}</small>
    </div>
    <div class="quick-pair">
      ${bundled ? `<button type="button" class="link-btn" data-use-bundled title="${esc(platform.bundledCore)}">${esc(t('Use bundled builds'))}</button>` : ''}
      ${renderChoices('option', 'engineBuild', 'Engine build', build, [
        { value: 'original', label: 'Original' }, { value: 'optimized', label: 'Optimized', disabled: !available },
        ...(legacy == null ? [] : [{ value: 'legacy', label: 'Legacy', disabled: !legacy, title: legacyHint }]),
      ])}
    </div>
  </fieldset>`
}
