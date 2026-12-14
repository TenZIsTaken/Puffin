export interface Preferences {
  gameDir: string | null
  resolution: string
  scalingMode: '1/1' | '2/3'
  upscaler: 'game' | 'metalfx'
  frameGeneration: 'off' | '2x'
  metalMode: 3 | 4
  displayMode: 'windowed' | 'borderless'
  frameRate: number
  textureDetail: number
  motionBlur: boolean
  depthOfField: boolean
  despeckle: boolean
  perfOverlay: boolean
}

export interface MacRuntime {
  gameDir: string
  driver: string
  hasHistory: boolean
  hasHistory3?: boolean
  hasHistory4?: boolean
  metalfx: boolean
  metalfxFg: boolean
}

export interface RunReport {
  upscaleFailed: boolean
  generationFailed: boolean
}

export function sessionWarning(report: RunReport): string {
  if (report.upscaleFailed && report.generationFailed) return 'MetalFX upscaling and frame generation could not be confirmed. Try TAAU.'
  if (report.upscaleFailed) return 'MetalFX upscaling could not be confirmed. Try TAAU.'
  if (report.generationFailed) return 'MetalFX frame generation could not be confirmed. Try switching it off.'
  return ''
}

export const supportsNative = (output: string) => output === '1280x720'
export const supportsMetalFX = (output: string) => output === '1280x720' || output === '1920x1080'

export function hasPipelineHistory(runtime: MacRuntime, mode: Preferences['metalMode']): boolean {
  return (mode === 4 ? runtime.hasHistory4 : runtime.hasHistory3) ?? runtime.hasHistory
}

export function changeOutput(settings: Preferences, output: string): Preferences {
  const next = { ...settings, resolution: output }
  if (!supportsNative(output)) next.scalingMode = '2/3'
  if (!supportsMetalFX(output)) {
    next.upscaler = 'game'
    next.frameGeneration = 'off'
  }
  return next
}

export function changeUpscaling(settings: Preferences, choice: string, runtime?: MacRuntime): Preferences {
  if (choice === 'metalfx' && runtime?.metalfx && supportsMetalFX(settings.resolution)) {
    return { ...settings, upscaler: 'metalfx', scalingMode: '2/3' }
  }
  if (choice === '2/3' || (choice === '1/1' && supportsNative(settings.resolution))) {
    return { ...settings, upscaler: 'game', scalingMode: choice, frameGeneration: 'off' }
  }
  return settings
}

export function changeGeneration(settings: Preferences, choice: string, runtime?: MacRuntime): Preferences {
  if (choice === 'off') return { ...settings, frameGeneration: 'off' }
  if (choice === '2x' && runtime?.metalfx && runtime.metalfxFg && settings.upscaler === 'metalfx'
      && settings.scalingMode === '2/3' && supportsMetalFX(settings.resolution)) {
    return { ...settings, frameGeneration: '2x', metalMode: 4 }
  }
  return settings
}

export function changeMetalMode(settings: Preferences, mode: Preferences['metalMode']): Preferences {
  return { ...settings, metalMode: mode, frameGeneration: mode === 3 ? 'off' : settings.frameGeneration }
}

// A profile moved to another Mac can request a feature unavailable there.
// Keep unrelated settings and never turn on an experiment during validation.
export function availableSettings(settings: Preferences, runtime: MacRuntime): Preferences {
  if (settings.upscaler === 'metalfx' && !runtime.metalfx) {
    return changeUpscaling(settings, '2/3')
  }
  if (settings.frameGeneration === '2x' && !runtime.metalfxFg) {
    return changeGeneration(settings, 'off')
  }
  return settings
}

export function renderSize({resolution, scalingMode, upscaler}: Preferences): string {
  // The external scaler aligns its input width. The game's TAAU chooses its own size.
  if (upscaler === 'metalfx' && resolution === '1280x720' && scalingMode === '2/3') return '≈ 848 × 480'
  const scale = scalingMode === '1/1' ? 1 : 2 / 3
  const dimensions = resolution.split('x').map(n => Math.round(Number(n) * scale))
  return (scale === 1 ? '' : '≈ ') + dimensions.join(' × ')
}

export function resetGraphics(prefs: Preferences, defaults: Preferences): Preferences {
  return { ...defaults, gameDir: prefs.gameDir }
}
