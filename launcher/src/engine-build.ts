import { setNotice } from './feedback'
import { t } from './i18n'
import { isBusyProcess } from './render'
import { state } from './state'
import { esc, renderChoices } from './ui'

// Translate the check before substituting the executable in its localized copy.
export function engineCheckText(id: string, text: string): string {
  return (id === 'gpupref' || id === 'nvprofile') && state.config.launch.engineBuild === 'optimized'
    ? text.replace('puffin.exe', 'puffin-optimized.exe') : text
}

export function activeCorePath(): string {
  const base = state.config.paths.larpExe
  return state.boot?.platform?.optimizedAvailable && state.config.launch.engineBuild === 'optimized'
    ? base.replace(/[^\\/]+$/, 'puffin-optimized.exe') : base
}

export function engineBuildLocked(): boolean {
  return isBusyProcess() || state.stopping || state.runtimeBusy || state.modsBusy ||
    state.updateInstalling || !!state.setupBusy || !!state.boot?.platform?.importPath
}

export function invalidateEngineChecks(): void {
  if (state.shaderResult?.notice && state.shaderResult.notice === state.notice) setNotice()
  state.shaderResult = undefined
  // A PC check already in flight may refer to the previous executable.
  state.setupRevision++
  const dependent = ['cpu', 'nvprofile', 'gpupref', 'shaders']
  state.setupChecks = state.setupChecks.filter(check => !dependent.includes(check.id))
  for (const id of dependent) delete state.setupResults[id]
}

export function renderEngineBuild(): string {
  const platform = state.boot?.platform
  if (state.config.linux || platform?.optimizedAvailable == null) return ''
  const available = platform.optimizedAvailable
  const hint = available
    ? t('Optimized is experimental. It schedules work by cost and reuses locks for draw calls. Both builds share saves but use separate caches.')
    : t('Optimized needs puffin-optimized.exe beside puffin.exe.')
  const bundled = !available && platform.bundledCore && platform.bundledCore !== state.config.paths.larpExe
  return `<fieldset id="engine-build" class="quick-item" aria-label="${esc(t('Engine build'))}"${engineBuildLocked() ? ' disabled' : ''}>
    <div class="quick-copy">
      <span class="quick-label">${esc(t('Engine build'))}</span>
      <small class="quick-hint">${esc(hint)}</small>
    </div>
    <div class="quick-pair">
      ${bundled ? `<button type="button" class="link-btn" data-use-bundled title="${esc(platform.bundledCore)}">${esc(t('Use bundled builds'))}</button>` : ''}
      ${renderChoices('option', 'engineBuild', 'Engine build', state.config.launch.engineBuild ?? 'original', [
        { value: 'original', label: 'Original' }, { value: 'optimized', label: 'Optimized', disabled: !available },
      ])}
    </div>
  </fieldset>`
}
