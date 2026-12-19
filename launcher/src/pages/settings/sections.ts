import {
  advancedEngineFields, advancedOverrideFields, dualsenseFields, gameTabLaunchFields,
  gameTabPathKeys, graphicsTabFields, keybindGroups, postfxFields, settingsTabs, upscalingTabFields, worldFields,
} from '../../controls'
import type { Definition, LaunchOptions, SettingsTab } from '../../types'
import { bindingDefaults } from './bindings'

export type Section = { id: SettingsTab; label: string; keys: string[] }

const optimizedFields = new Set([
  'puffin_frame_warp', 'frame_warp_reach', 'rainFix', 'rain_fix', 'perf_alerts', 'autoWorkers',
  'adaptiveTranslators', 'lateObjects',
  'hdr_peak_brightness', 'hdr_black_level', 'hdr_brightness', 'hdr_paper_white',
])

// Legacy uses its own graphics profile and settings file. This allowlist also
// keeps ordinary settings out of search, reset and keyboard navigation.
const legacySections: Partial<Record<SettingsTab, string[]>> = {
  graphics: ['perfOverlay'],
  game: ['language', 'uiScale', 'theme', 'palette', 'version', 'rememberWindowState', 'desktopShortcut'],
  folders: ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'importSaves'],
}

export function settingsSections(definitions: Iterable<Definition>, overrides: readonly string[] = [],
  engine: LaunchOptions['engineBuild'] = 'original'): Section[] {
  if (engine === 'legacy') return settingsTabs.flatMap(tab => {
    const keys = legacySections[tab.id]
    return keys ? [{ ...tab, keys }] : []
  })
  const sections: Record<SettingsTab, string[]> = {
    graphics: graphicsTabFields,
    upscaling: upscalingTabFields,
    quality: worldFields,
    effects: postfxFields,
    keybinds: [...Object.keys(bindingDefaults), ...keybindGroups.flatMap(group => group.actions.map(action => action.key))],
    controller: dualsenseFields,
    game: ['language', 'uiScale', 'theme', 'palette', 'version', 'rememberWindowState', 'desktopShortcut', ...overrides.map(id => 'runner-' + id), ...gameTabLaunchFields],
    folders: [...gameTabPathKeys, 'importSaves', 'driverProfile'],
    advanced: [...advancedEngineFields, ...advancedOverrideFields, 'shaderReplace'],
    experimental: [...definitions].filter(def => def.advanced).map(def => def.key),
  }
  return settingsTabs.map(tab => ({
    ...tab,
    keys: engine === 'optimized' ? sections[tab.id] : sections[tab.id].filter(key => !optimizedFields.has(key)),
  }))
}

// Only When::Start settings must wait for another launch. When::Reset
// settings can also take effect when the game recreates its renderer.
export const startOnly = new Set([
  'resolution', 'hdr', 'depth_of_field', 'vignette', 'aim_vignette', 'dark_edges',
  'heat_haze', 'reflection_quality', 'prompts',
])
