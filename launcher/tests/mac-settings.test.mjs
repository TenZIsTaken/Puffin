import assert from 'node:assert/strict'
import test from 'node:test'
import {
  availableSettings, changeGeneration, changeMetalMode, changeOutput, changeUpscaling,
  hasPipelineHistory, renderSize, resetGraphics, sessionWarning, supportsNative,
} from '../mac/settings.ts'

const defaults = {
  gameDir: null, resolution: '1280x720', scalingMode: '1/1', frameRate: 30,
  upscaler: 'game', frameGeneration: 'off', metalMode: 3,
  displayMode: 'windowed', textureDetail: 0, motionBlur: false,
  depthOfField: false, despeckle: true, perfOverlay: false,
}

const available = {metalfx: true, metalfxFg: true}
const hd = changeOutput(defaults, '1920x1080')
const metalfx = changeUpscaling(hd, 'metalfx', available)
const generated = changeGeneration(metalfx, '2x', available)

test('only checked 720p offers native scaling and larger outputs select TAAU', () => {
  assert.ok(supportsNative(defaults.resolution))
  assert.equal(renderSize(defaults), '1280 × 720')
  for (const size of ['1664x936','1920x1080','2560x1440','3840x2160']) {
    assert.equal(supportsNative(size), false)
    assert.equal(changeOutput(defaults, size).scalingMode, '2/3')
  }
  assert.equal(renderSize(hd), '≈ 1280 × 720')
  assert.equal(renderSize(changeOutput(hd, '1280x720')), '≈ 853 × 480')
  assert.equal(defaults.scalingMode, '1/1')
})

test('MetalFX requires 720p or 1080p output, a verified bridge and two-thirds scale', () => {
  for (const output of ['1664x936', '2560x1440', '3840x2160']) {
    const settings = changeOutput(defaults, output)
    assert.equal(changeUpscaling(settings, 'metalfx', available), settings)
  }
  assert.equal(changeUpscaling(hd, 'metalfx'), hd)
  assert.equal(changeUpscaling(hd, 'metalfx', {...available, metalfx: false}), hd)
  assert.equal(changeUpscaling(hd, '1/1', available), hd)
  assert.deepEqual(metalfx, {...hd, upscaler: 'metalfx', scalingMode: '2/3'})
  assert.equal(renderSize(metalfx), '≈ 1280 × 720')
})

test('720p MetalFX uses an aligned 480p input and keeps generation only for matching settings', () => {
  assert.equal(changeUpscaling(defaults, 'metalfx'), defaults)
  const low = changeUpscaling(defaults, 'metalfx', available)
  assert.deepEqual(low, {...defaults, upscaler: 'metalfx', scalingMode: '2/3'})
  assert.equal(renderSize(low), '≈ 848 × 480')
  assert.equal(renderSize(changeUpscaling(low, '2/3')), '≈ 853 × 480')
  const lowGenerated = changeGeneration(low, '2x', available)
  assert.deepEqual(lowGenerated, {...low, frameGeneration: '2x', metalMode: 4})
  assert.deepEqual(changeOutput(generated, '1280x720'), lowGenerated)
  assert.deepEqual(changeOutput(lowGenerated, '1920x1080'), generated)
  assert.deepEqual(changeUpscaling(lowGenerated, '1/1'), {...defaults, metalMode: 4})
  assert.equal(changeUpscaling(lowGenerated, '2/3').frameGeneration, 'off')
  assert.equal(changeOutput(lowGenerated, '1664x936').frameGeneration, 'off')
  assert.deepEqual(resetGraphics(lowGenerated, defaults), defaults)
})

test('2× generation opts into Metal 4 and is disabled by incompatible changes', () => {
  assert.equal(changeGeneration(hd, '2x', available), hd)
  assert.equal(changeGeneration(metalfx, '2x', {...available, metalfxFg: false}), metalfx)
  assert.deepEqual(generated, {...metalfx, frameGeneration: '2x', metalMode: 4})
  assert.deepEqual(changeMetalMode(generated, 3), metalfx)
  assert.deepEqual(changeGeneration(generated, 'off'), {...metalfx, metalMode: 4})
  assert.deepEqual(changeUpscaling(generated, '2/3'), {...hd, metalMode: 4})
  assert.deepEqual(changeOutput(generated, '1920x1080'), generated)
  for (const resolution of ['1664x936', '2560x1440', '3840x2160']) {
    const output = changeOutput(generated, resolution)
    assert.deepEqual(output, {...hd, resolution, metalMode: 4})
    assert.equal(changeOutput(output, '1920x1080').frameGeneration, 'off')
  }
  assert.equal(changeMetalMode(hd, 4).frameGeneration, 'off')
})

test('a different runtime drops unavailable features without losing unrelated choices', () => {
  const settings = {...generated, gameDir: '/Game Folder', frameRate: 40}
  assert.equal(availableSettings(settings, available), settings)
  const noGeneration = availableSettings(settings, {...available, metalfxFg: false})
  assert.deepEqual(noGeneration, {...settings, frameGeneration: 'off'})
  assert.deepEqual(availableSettings(settings, {...available, metalfx: false}), {...noGeneration, upscaler: 'game'})
  assert.deepEqual(availableSettings(settings, {}), {...noGeneration, upscaler: 'game'})
  assert.equal(settings.frameGeneration, '2x')
})

test('pipeline readiness tracks the selected Metal mode, including an empty cache', () => {
  const runtime = {hasHistory: true, hasHistory3: false, hasHistory4: true}
  assert.equal(hasPipelineHistory(runtime, 3), false)
  assert.equal(hasPipelineHistory(runtime, 4), true)
  assert.equal(hasPipelineHistory({hasHistory: false, hasHistory3: true}, 3), true)
  assert.equal(hasPipelineHistory({hasHistory: false}, 4), false)
})

test('the launcher distinguishes a frame generation failure from an upscale failure', () => {
  assert.equal(sessionWarning({upscaleFailed: false, generationFailed: false}), '')
  assert.match(sessionWarning({upscaleFailed: false, generationFailed: true}), /frame generation could not be confirmed/)
  assert.match(sessionWarning({upscaleFailed: true, generationFailed: false}), /upscaling could not be confirmed/)
  assert.match(sessionWarning({upscaleFailed: true, generationFailed: true}), /upscaling and frame generation could not be confirmed/)
})

test('reset restores Mac graphics and keeps the selected game', () => {
  const prev = { ...generated, gameDir: '/Game Folder', frameRate: 60, perfOverlay: true }
  assert.deepEqual(resetGraphics(prev, defaults), {...defaults, gameDir: prev.gameDir})
})
