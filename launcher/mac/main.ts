import '../src/theme.css'
import '../src/style.css'
import '../src/shell.css'
import './style.css'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import { icons, type SegmentedOption } from '../src/controls'
import { esc, navigationIndex, renderChoices, renderSwitch } from '../src/ui'
import {
  availableSettings, changeGeneration, changeMetalMode, changeOutput, changeUpscaling, hasPipelineHistory,
  renderSize, resetGraphics, sessionWarning, supportsMetalFX, supportsNative,
  type MacRuntime, type Preferences, type RunReport,
} from './settings'

interface Bootstrap {
  prefs: Preferences
  defaults: Preferences
  sizes: string[]
  chip: string | null
  memory: number | null
  version: string
  warning: string | null
  reference: boolean
  busy: boolean
}
const tabs = {
  display: ['Display', icons.brand],
  graphics: ['Graphics', icons.settings],
  shaders: ['Shader cache', icons.shaders],
  game: ['Game folder', icons.folder],
}
type Tab = keyof typeof tabs
type Job = 'play' | 'pipelines' | 'blends' | 'shaders'
const labels: Record<Job, string> = {
  play: 'Launching game…', pipelines: 'Preparing pipelines…',
  shaders: 'Translating shaders…', blends: 'Preparing blend variants…',
}
const app = document.querySelector<HTMLDivElement>('#app')!
let boot: Bootstrap
let config: Preferences
let tab: Tab = 'display'
let runtime: MacRuntime | undefined
let checking = false
let waitingForFiles = false
let job: Job | undefined
let playing = false
let closing = false
let progress = ''
let notice = ''
let failed = false
let saving = false
let saveError = ''
let saves = Promise.resolve()

function announce(text: string, error = false) {
  notice = text
  failed = error
  status()
}

function status() {
  const text = document.getElementById('mac-status')
  const issue = saveError || (failed && notice)
  if (text) {
    const checkText = waitingForFiles ? 'Checking files… Look for a macOS prompt if Puffin or the game is on an external drive.' :
      'Checking game and runtime…'
    text.textContent = issue || notice || (checking ? checkText :
      job ? (closing ? 'Closing game…' : playing ? 'Game running' : labels[job] + progress) :
      runtime ? 'Ready to play' : 'Select your game folder')
    text.dataset.state = issue ? 'error' : job || checking ? 'active' : runtime ? 'ready' : 'waiting'
  }
  const saved = document.getElementById('mac-saved')
  if (saved) saved.textContent = boot.reference ? 'Test session · Progress discarded' :
    saving ? 'Saving…' : saveError ? 'Changes unsaved' : 'Changes saved automatically'
}

function edit(next: Preferences) {
  if (job) return
  config = next
  saving = true
  saveError = ''
  if (!failed) notice = ''
  render()
  // Serialize rapid changes so an older write cannot replace a newer one.
  saves = saves.then(async () => {
    try {
      await invoke('mac_save', { prefs: next })
    } catch (error) {
      if (config === next) saveError = String(error)
    } finally {
      if (config === next) saving = false
      status()
    }
  })
}

async function check(gameDir: string | null, commit = false) {
  if (checking || job) return
  checking = true
  const hint = window.setTimeout(() => { waitingForFiles = true; status() }, 4000)
  announce('')
  render()
  try {
    runtime = await invoke<MacRuntime>('mac_check', {gameDir})
    // Don't rewrite a saved profile on startup just because the user changed machines.
    const saved = config
    config = availableSettings(config, runtime)
    if (commit) edit({...config, gameDir})
    if (boot.warning) {
      announce(boot.warning, true)
      boot.warning = null
    } else if (config.upscaler !== saved.upscaler) {
      announce('MetalFX is unavailable on this Mac. Using TAAU with frame generation off.')
    } else if (config.frameGeneration !== saved.frameGeneration) {
      announce('MetalFX 2× is unavailable on this Mac. Frame generation is off.')
    }
  } catch (e) {
    if (!commit || !runtime) {
      runtime = undefined
      tab = 'game'
    }
    announce(String(e), true)
  } finally {
    window.clearTimeout(hint)
    waitingForFiles = false
    checking = false
    render()
  }
}

function button(action: string, label: string, icon = '', disabled = false) {
  return `<button class="btn" type="button" data-action="${action}" ${disabled ? 'disabled' : ''}>${icon}${label}</button>`
}
function row(title: string, help: string, control: string, labelFor?: string) {
  const label = labelFor ? `<label for="${labelFor}">${title}</label>` : `<strong>${title}</strong>`
  return `<div class="mac-row"><div>${label}<p>${help}</p></div>${control}</div>`
}
function choices(key: keyof Preferences, label: string, options: SegmentedOption[], current = String(config[key])) {
  return renderChoices('option', key, label, current, options, checking || !!job)
}
function toggle(key: 'despeckle'|'motionBlur'|'depthOfField'|'perfOverlay', title: string, help: string) {
  return row(title, help, renderSwitch('option', key, title, config[key], checking || !!job), 'option-' + key)
}

function display() {
  const native = supportsNative(config.resolution)
  const metalfx = config.upscaler === 'metalfx'
  const generation = config.frameGeneration === '2x'
  const method = metalfx ? 'MetalFX · SDR' : config.scalingMode === '1/1' ? 'Native' : 'TAAU'
  const unavailable = !runtime ? 'Check the game folder to verify MetalFX support.' :
    !runtime.metalfx ? 'This runtime lacks the MetalFX bridge.' :
    !supportsMetalFX(config.resolution) ? 'Select 1280 × 720 or 1920 × 1080 to use MetalFX.' : ''
  const scalingHint = native ? 'MetalFX renders at about 848 × 480. Fine detail may soften.' :
    'Both temporal methods render at 1280 × 720.'
  const noGeneration = runtime && (!runtime.metalfxFg || !runtime.metalfx) ?
    'MetalFX frame generation is unavailable on this Mac.' :
    !metalfx ? 'Select MetalFX upscaling to enable 2×.' : unavailable
  const size = esc(config.resolution.replace('x', ' × '))
  const high = Number(config.resolution.split('x')[0]) >= 2560
  const select = `<div class="mac-size"><select class="select-native" id="resolution" ${checking || job ? 'disabled' : ''}>
    ${boot.sizes.map(s => `<option value="${esc(s)}" ${s === config.resolution ? 'selected' : ''}>${esc(s.replace('x', ' × '))}</option>`).join('')}
    </select>${icons.chevron}</div>`
  return `<div class="mac-flow">
      <div><small>Render size</small><strong>${renderSize(config)}</strong></div>
      <span class="mac-connector">${icons.arrowRight}</span>
      <div><small>Output size</small><strong>${size}</strong></div>
      <span class="mac-method">${method}${config.scalingMode === '1/1' ? '' : ' · ⅔ scale'}</span>
    </div>`
    + row('Resolution', high ? '<span class="mac-warning">High memory use. Large outputs may stutter or fail to load.</span>' :
      'Choose the game’s 16∶9 output size.', select, 'resolution')
    + row('Upscaling', unavailable || scalingHint,
      choices('scalingMode', 'Upscaling', [
        {value:'1/1', label:'Native', disabled:!native, title: native ? undefined : 'Select 1280 × 720 for native rendering'},
        {value:'2/3', label:'TAAU', title:'Use the game’s built-in temporal upscaler'},
        {value:'metalfx', label:'MetalFX', disabled:!!unavailable, title:unavailable || 'Use Apple’s temporal upscaler'},
      ], metalfx ? 'metalfx' : config.scalingMode))
    + row('Frame generation', noGeneration || (generation ?
      '<span class="mac-warning">Experimental. Fast motion may show artifacts.</span>' :
      'Experimental. Selecting 2× also enables Metal 4.'),
      choices('frameGeneration', 'Frame generation', [
        {value:'off', label:'Off'},
        {value:'2x', label:'MetalFX 2×', disabled:!!noGeneration, title:noGeneration || 'Generate one frame between two rendered frames'},
      ]))
    + row('Metal mode', generation ? 'Switching to Metal 3 turns off frame generation.' :
      'Metal 4 is experimental and has a separate shader cache.',
      choices('metalMode', 'Metal mode', [{value:'3',label:'Metal 3'}, {value:'4',label:'Metal 4'}]))
    + row('Frame rate cap', generation ? 'Limits rendered FPS before frame generation.' : 'Maximum frames per second. Actual performance varies.',
      choices('frameRate', 'Frame rate cap in FPS', [20,30,40,60].map(n => ({value:String(n), label:String(n)}))))
    + row('Window mode', 'Press Alt + Enter to switch during play.',
      choices('displayMode', 'Window mode', [{value:'windowed',label:'Windowed'}, {value:'borderless',label:'Borderless'}]))
}

function graphics() {
  return row('Texture detail', 'Lower levels reduce memory use at all distances.',
      choices('textureDetail', 'Texture detail', [{value:'0',label:'Full'}, {value:'1',label:'−1 level'}, {value:'2',label:'−2 levels'}]))
    + toggle('despeckle', 'Reduce speckling', 'Filter dark dots on surfaces. Fine details may look softer.')
    + toggle('motionBlur', 'Motion blur', 'Blur objects as the camera moves.')
    + toggle('depthOfField', 'Depth of field', 'Allow the game to soften out-of-focus areas. Experimental.')
    + toggle('perfOverlay', 'Performance overlay', 'Show FPS, frame time and memory use. Press F9 to toggle.')
}

function shaders() {
  const blocked = !runtime || !!job || checking
  const history = runtime && hasPipelineHistory(runtime, config.metalMode)
  const needsHistory = blocked || !history
  return `<p class="mac-intro">Prepare local shaders and pipelines for Metal ${config.metalMode} while the game is closed. The first pass can take several minutes and uses additional disk space.</p>`
    + row('Graphics pipelines', 'Prepare up to 2,048 predictions from past gameplay.',
      button('pipelines','Prepare pipelines',icons.shaders,needsHistory))
    + row('Blend variants', 'Warm compatible dual-source blending states. Experimental.',
      button('blends','Prepare variants',icons.spark,needsHistory))
    + row('Shader translation', 'Translate shader programs from the selected game.',
      button('shaders','Prepare shaders',icons.shaders,blocked))
    + (runtime && !history ? `<p class="mac-warning">Enter the world once with Metal ${config.metalMode} to build pipeline history for this mode.</p>` : '')
}

function game() {
  const path = runtime?.gameDir || config.gameDir
  const busy = checking || !!job
  return `<p class="mac-intro">Choose a folder containing the supported game executable or its parent folder. Puffin verifies the build before launch.</p>
    <div class="mac-path">${icons.folder}<span>${esc(path || 'No game selected')}</span></div>
    <div class="mac-actions">${button('pick','Choose folder…','',busy)} ${button('auto','Auto-detect',icons.refresh,busy)}</div>`
    + row('Console profile', 'The Apple silicon preview uses Series S memory budgets.', '<strong>Series S</strong>')
    + row('Local logs', 'Open the private session logs in Finder.', button('logs','Open logs',icons.folder))
    + `<p class="mac-intro">${boot.reference ? 'This session uses a temporary save. Progress and launcher changes are discarded.' :
      'Game progress stays in your local Mac profile. Display and graphics changes apply at the next launch.'}</p>`
}

function render() {
  const focus = document.activeElement?.id
  const prev = document.getElementById('mac-content')
  const scroll = prev?.dataset.tab === tab ? prev.scrollTop : 0
  const ready = runtime && !checking
  const resetting = tab === 'display' || tab === 'graphics'
  app.innerHTML = `<div class="shell">
      <aside class="rail">
        <div class="wordmark" role="img" aria-label="Puffin">
          <img class="wordmark-icon" src="/puffin.svg" width="44" height="44" alt="" draggable="false">
          <span class="wordmark-name">Puffin</span>
        </div>
        <nav class="rail-nav" role="tablist" aria-label="Launcher" aria-orientation="vertical">
          ${Object.entries(tabs).map(([key,[title,icon]]) => `<button type="button" id="nav-${key}" class="nav-item" role="tab" data-tab="${key}"
            aria-selected="${key===tab}" tabindex="${key===tab ? 0 : -1}" aria-controls="mac-content">${icon}<span>${title}</span></button>`).join('')}
        </nav>
        <div class="mac-system"><strong>${esc(boot.chip || 'Apple silicon')}</strong>
          ${boot.memory ? `<span>${boot.memory} GB unified memory</span>` : ''}
          ${runtime ? `<span>D3DMetal ${esc(runtime.driver)}</span>` : ''}
          <small>Mac preview · v${esc(boot.version)}</small>
        </div>
      </aside>
      <main id="mac-content" data-tab="${tab}" role="tabpanel" aria-labelledby="nav-${tab}">
        <header><h1>${tabs[tab][0]}</h1>${resetting ? button('reset','Reset graphics',icons.revert,checking || !!job) : ''}</header>
        ${{display,graphics,game,shaders}[tab]()}
      </main>
    </div>
    <footer class="actionbar">
      <div class="mac-status-area"><div id="mac-status" role="status"></div><small id="mac-saved"></small></div>
      ${failed ? button('logs','Logs',icons.folder) : ''}
      <button id="mac-play" class="btn primary btn-launch ${playing?'is-running':''}" data-action="${playing?'close':'play'}" type="button"
        ${(!ready || (job && !playing) || closing) ? 'disabled' : ''}>${playing ? icons.stop+'Close game' : icons.play+'Play'}</button>
    </footer>`
  document.getElementById('mac-content')!.scrollTop = scroll
  if (focus) document.getElementById(focus)?.focus({preventScroll:true})
  status()
}

async function run(kind: Job) {
  if (job || !runtime || checking) return
  job = kind
  playing = false
  progress = ''
  announce('')
  render()
  await saves
  try {
    // Pin the validated game, even if another folder appeared after auto-detection.
    const report = await invoke<RunReport>('mac_run',
      { job: kind, prefs: { ...config, gameDir: runtime.gameDir } })
    job = undefined
    playing = closing = false
    if (kind === 'play') await check(config.gameDir)
    const warning = sessionWarning(report)
    if (!failed && warning) announce(warning, true)
    else if (!failed && !notice) announce(kind === 'play' ? 'Game closed' : 'Preparation finished')
  } catch (e) {
    announce(String(e), true)
  } finally {
    job = undefined
    playing = closing = false
    render()
  }
}

async function action(name: string) {
  try {
    switch (name) {
      case 'pick': {
        const path = await open({directory:true, multiple:false, title:'Choose game folder'})
        if (path) await check(path, true)
        break
      }
      case 'auto': await check(null, true); break
      case 'logs': await invoke('mac_logs'); break
      case 'reset': edit(resetGraphics(config, boot.defaults)); break
      case 'play': case 'shaders': case 'pipelines': case 'blends': await run(name); break
      case 'close':
        if (!playing || closing) return
        closing = true
        announce('')
        render()
        await invoke('mac_close_game')
        break
    }
  } catch (e) {
    closing = false
    announce(String(e), true)
    render()
  }
}

function wire() {
  app.addEventListener('click', event => {
    const b = (event.target as HTMLElement).closest('button')
    if (!b || b.disabled) return
    const { tab: page, action: act, segKey: key, segValue: value } = b.dataset
    if (page) { tab = page as Tab; render(); return }
    if (act) { void action(act); return }
    if (!key || !value) return
    if (key === 'scalingMode') edit(changeUpscaling(config, value, runtime))
    else if (key === 'frameGeneration') edit(changeGeneration(config, value, runtime))
    else if (key === 'metalMode') edit(changeMetalMode(config, value === '4' ? 4 : 3))
    else edit({...config, [key]: key === 'frameRate' || key === 'textureDetail' ? Number(value) : value})
  })
  app.addEventListener('change', event => {
    const field = event.target as HTMLInputElement
    if (field.id === 'resolution') edit(changeOutput(config, field.value))
    if (field.dataset.option) edit({...config, [field.dataset.option]: field.checked})
  })
  app.addEventListener('keydown', event => {
    const el = event.target as HTMLElement
    const group = el.closest('[role="radiogroup"],[role="tablist"]')
    if (!group) return
    const buttons = Array.from(group.querySelectorAll<HTMLButtonElement>('button:enabled'))
    const target = navigationIndex(event.key, buttons.indexOf(el as HTMLButtonElement), buttons.length, false)
    if (target === null) return
    event.preventDefault()
    buttons[target].focus()
    buttons[target].click()
  })
}

async function main() {
  boot = await invoke<Bootstrap>('mac_bootstrap')
  config = boot.prefs
  wire()
  await listen<string>('mac-progress', ({payload}) => {
    if (!job) return
    if (payload === 'playing' && job === 'play') { playing = true; render() }
    else if (payload === 'close-failed') announce('Close the game from its own window to finish.', true)
    else { progress = ' ' + payload; status() }
  })
  await listen('mac-busy', () => announce(playing ? 'Close the game before quitting.' : 'Wait for preparation to finish.'))
  if (boot.busy) {
    app.textContent = 'Puffin is already running. Close the game or wait for preparation, then reopen the launcher.'
    return
  }
  await check(config.gameDir)
}

main().catch(e => { app.textContent = 'Could not open the Mac launcher. ' + String(e) })
