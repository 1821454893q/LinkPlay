<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { invoke, isTauri } from '@tauri-apps/api/core'

type Status = { pairing?:boolean; phase: string; message: string; pin: string; control: boolean; width: number; height: number; kbps:number; rtt:number; udp:boolean; repaired:number; dropped:number; hardware: boolean; fps: number; bytes: number }
const idle = (): Status => ({phase:'idle',message:'',pin:'',control:false,width:0,height:0,kbps:0,rtt:0,udp:false,repaired:0,dropped:0,hardware:false,fps:0,bytes:0})
const host = ref(false)
const displays = ref('等待检测')
const ips = ref<string[]>([])
const status = ref<Status>(idle())
const moonlight = ref(false)
const phonePin = ref('')
const allowControl = ref(false)
const mbps = ref(5)
const ip = ref('')
const pin = ref('')
const busy = ref(false)
const hasFrame = ref(false)
let generation = 0
const drawnFps = ref(0)
type PixelEvent = { getBuffer(): ArrayBuffer }
type WebView = {
  addEventListener(name: 'sharedbufferreceived', listener: (e: PixelEvent) => void): void
  removeEventListener(name: 'sharedbufferreceived', listener: (e: PixelEvent) => void): void
  releaseBuffer(buffer: ArrayBuffer): void
}
const webview = (window as Window & {chrome?: {webview?: WebView}}).chrome?.webview
let sharedPixels: ArrayBuffer | undefined
function onPixels(event: PixelEvent) {
  if (sharedPixels) webview?.releaseBuffer(sharedPixels)
  sharedPixels = event.getBuffer()
}
let framePending = false
let frameTick = 0
let drawn = 0
let periodStart = 0
const viewer = ref<HTMLCanvasElement | null>(null)
const heldKeys = new Set<number>()
const heldButtons = new Set<number>()
let moveX = 0, moveY = 0, moveScheduled = 0
let disposed = false

async function refresh() {
  if (!isTauri()) { displays.value = '请在桌面端检测'; return }
  try { displays.value = (await invoke<number>('display_count')) + ' 台' }
  catch { displays.value = '检测失败' }
}

function clearFrame() {
  generation++
  drawn = drawnFps.value = periodStart = 0
  hasFrame.value = false
  heldKeys.clear()
  heldButtons.clear()
  cancelAnimationFrame(moveScheduled)
  moveScheduled = 0
}

async function stop() {
  releaseInput()
  try { await invoke('stop') } catch (e) { status.value.message = String(e) }
  phonePin.value = ''
  status.value = idle()
  clearFrame()
}

async function submitPhonePin() {
  if (busy.value || !/^\d{4}$/.test(phonePin.value)) return
  busy.value = true
  try {
    await invoke('moonlight_pin', {pin: phonePin.value})
  } catch (e) { status.value.message = String(e) }
  finally { phonePin.value = ''; busy.value = false }
}

async function startHost() {
  if (busy.value) return
  busy.value = true
  try {
    status.value = await invoke<Status>('start_host', {control: allowControl.value, moonlight: moonlight.value})
  } catch (e) { status.value.message = String(e) }
  finally { busy.value = false }
}

async function connect() {
  if (busy.value) return
  busy.value = true
  try {
    status.value = await invoke<Status>('connect', {ip: ip.value.trim(), pin: pin.value.trim(), mbps: mbps.value})
  } catch (e) { status.value.message = String(e) }
  finally { busy.value = false }
}

function switchMode(next: boolean) {
  if (status.value.phase !== 'idle') return
  status.value.message = ''
  host.value = next
}

async function send(message: object) {
  try { await invoke('input', {message}) }
  catch (e) { status.value.message = String(e) }
}

function releaseInput() {
  cancelAnimationFrame(moveScheduled)
  moveScheduled = 0
  for (const vk of heldKeys) void send({type:'key', vk, down:false})
  for (const button of heldButtons) void send({type:'button', button, down:false})
  heldKeys.clear()
  heldButtons.clear()
}

const keyCodes: Record<string, number> = {
  Backspace:8, Tab:9, Enter:13, NumpadEnter:13, ShiftLeft:16, ShiftRight:16, ControlLeft:17, ControlRight:17,
  AltLeft:18, AltRight:18, Pause:19, CapsLock:20, Escape:27, Space:32, PageUp:33, PageDown:34, End:35, Home:36,
  ArrowLeft:37, ArrowUp:38, ArrowRight:39, ArrowDown:40, Insert:45, Delete:46, MetaLeft:91, MetaRight:92,
  ContextMenu:93, NumpadMultiply:106, NumpadAdd:107, NumpadSubtract:109, NumpadDecimal:110, NumpadDivide:111,
  Numpad0:96, Numpad1:97, Numpad2:98, Numpad3:99, Numpad4:100, Numpad5:101, Numpad6:102, Numpad7:103, Numpad8:104, Numpad9:105,
  Minus:189, Equal:187, BracketLeft:219, BracketRight:221, Backslash:220, Semicolon:186, Quote:222, Backquote:192,
  Comma:188, Period:190, Slash:191
}
function virtualKey(code: string): number | undefined {
  if (keyCodes[code]) return keyCodes[code]
  if (/^Key[A-Z]$/.test(code)) return code.charCodeAt(3)
  if (/^Digit[0-9]$/.test(code)) return code.charCodeAt(5)
  if (/^F([1-9]|1[0-2])$/.test(code)) return 111 + Number(code.slice(1))
}

function onKey(event: KeyboardEvent) {
  if (!status.value.control) return
  const vk = virtualKey(event.code)
  if (!vk) return
  event.preventDefault()
  // 按住不放产生的重复事件只发送按下，不重复记录。
  if (event.type === 'keydown' && heldKeys.has(vk)) return send({type:'key', vk, down:true})
  if (event.type === 'keydown') heldKeys.add(vk)
  else heldKeys.delete(vk)
  void send({type:'key', vk, down:event.type === 'keydown'})
}

function position(event: MouseEvent) {
  const image = viewer.value
  if (!image) return {x:0, y:0}
  const rect = image.getBoundingClientRect()
  return {x: Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width)), y: Math.min(1, Math.max(0, (event.clientY - rect.top) / rect.height))}
}
function onMove(event: MouseEvent) {
  if (!status.value.control) return
  const next = position(event)
  moveX = next.x; moveY = next.y
  if (moveScheduled) return
  moveScheduled = requestAnimationFrame(() => { moveScheduled = 0; void send({type:'move', x:moveX, y:moveY}) })
}
function onButton(event: MouseEvent, down: boolean) {
  if (!status.value.control || event.button > 2) return
  event.preventDefault()
  if (!down && !heldButtons.has(event.button)) return
  cancelAnimationFrame(moveScheduled)
  moveScheduled = 0
  void send({type:'move', ...position(event)})
  if (down) { heldButtons.add(event.button); viewer.value?.focus() } else heldButtons.delete(event.button)
  void send({type:'button', button:event.button, down})
}
function onWheel(event: WheelEvent) {
  if (!status.value.control || !event.deltaY) return
  event.preventDefault()
  void send({type:'wheel', delta: event.deltaY < 0 ? 120 : -120})
}
function onVisibility() { if (document.hidden) releaseInput() }
function onPointerRelease() {
  for (const button of heldButtons) void send({type:'button', button, down:false})
  heldButtons.clear()
}

async function pollStatus() {
  if (!disposed && isTauri() && !busy.value && status.value.phase !== 'idle') {
    try {
      const before = generation
      const next = await invoke<Status>('status')
      if (before !== generation) return void window.setTimeout(pollStatus, 250)
      if (!next.pairing) phonePin.value = ''
      if (next.phase === 'connected') pin.value = ''
      status.value = next
      if (next.phase !== 'connected') clearFrame()
    } catch (e) { status.value.message = String(e) }
  }
  if (!disposed) window.setTimeout(pollStatus, 250)
}

function pumpFrames(now: number) {
  if (disposed) return
  frameTick = requestAnimationFrame(pumpFrames)
  if (host.value || status.value.phase !== 'connected') return
  if (!periodStart) periodStart = now
  if (now - periodStart >= 1000) {
    drawnFps.value = Math.round(drawn * 1000 / (now - periodStart))
    periodStart = now
    drawn = 0
  }
  // At most one IPC request in flight. Rust retains only the latest frame.
  if (!framePending) void drawLatest()
}

async function drawLatest() {
  framePending = true
  try {
    const before = generation
    const shared = sharedPixels
    const raw = await invoke<ArrayBuffer>('frame', {shared: !!shared})
    if (raw.byteLength >= 8 && before === generation && !disposed) {
      const header = new DataView(raw)
      const w = header.getUint32(0, true), h = header.getUint32(4, true)
      const data = raw.byteLength === 8 ? shared : raw
      const offset = raw.byteLength === 8 ? 0 : 8
      if (!data || !w || !h || data.byteLength < offset + w*h*4) throw Error('画面尺寸无效')
      hasFrame.value = true
      await nextTick()
      const canvas = viewer.value
      if (canvas && before === generation) {
        if (canvas.width !== w) canvas.width = w
        if (canvas.height !== h) canvas.height = h
        const pixels = new ImageData(new Uint8ClampedArray(data, offset, w*h*4), w, h)
        const ctx = canvas.getContext('2d', {alpha: false})
        if (!ctx) throw Error('无法创建画布')
        ctx.putImageData(pixels, 0, 0)
        drawn++
      }
    }
  } catch (e) { status.value.message = String(e) }
  finally { framePending = false }
}

const phaseNames: Record<string,string> = { idle:'未连接', connecting:'正在建立加密连接…', listening:'正在等待控制端', connected:'已连接远程桌面' }
onMounted(async () => {
  await refresh()
  if (isTauri()) {
    if (webview) {
      webview.addEventListener('sharedbufferreceived', onPixels)
      void invoke('share_pixels').catch(() => {}) // Binary IPC remains available.
    }
    ips.value = await invoke<string[]>('addresses')
    void pollStatus(); frameTick = requestAnimationFrame(pumpFrames)
    document.addEventListener('visibilitychange', onVisibility)
    window.addEventListener('blur', releaseInput); window.addEventListener('mouseup', onPointerRelease)
  }
})
onBeforeUnmount(() => { disposed = true; cancelAnimationFrame(frameTick); releaseInput(); clearFrame(); document.removeEventListener('visibilitychange', onVisibility)
  webview?.removeEventListener('sharedbufferreceived', onPixels)
  if (sharedPixels) webview?.releaseBuffer(sharedPixels)
  window.removeEventListener('blur', releaseInput); window.removeEventListener('mouseup', onPointerRelease) })
</script>

<template>
  <main :class="{desktop: status.phase === 'connected' && !host}">
    <header><b>◩　LinkPlay</b><small>{{ isTauri() ? 'Windows 桌面端' : '浏览器预览' }} · 0.4.0</small></header>
    <h1>远程桌面</h1>
    <nav>
      <button :disabled="status.phase !== 'idle' || busy" :class="{active:!host}" @click="switchMode(false)">控制其他设备</button>
      <button :disabled="status.phase !== 'idle' || busy" :class="{active:host}" @click="switchMode(true)">允许被控</button>
    </nav>
    <section v-if="host">
      <h2>{{ status.phase === 'connected' ? '远程设备已连接' : phaseNames[status.phase] }}</h2>
      <p>本机 IPv4　<strong>{{ ips.join('　') || '未检测到局域网地址' }}</strong></p>
      <p v-if="status.phase === 'idle' && status.message" role="status">{{ status.message }}</p>
      <template v-if="status.phase === 'idle'">
        <label><input type="checkbox" v-model="moonlight">使用 iOS Moonlight 连接（Tailscale）</label>
        <p v-if="moonlight">开启共享后，在手机 Moonlight 中手动添加下方提示的地址，再把手机显示的四位 PIN 输入这里。只共享主屏画面，不传声音。停止共享后需重新配对。</p>
        <p v-else>共享当前主显示器。连接通过 Noise 加密并核对访问码；使用 H.264 视频，最大宽度 1280，静止时减少发送。</p>
        <label><input type="checkbox" v-model="allowControl">允许控制端操作键盘和鼠标</label>

      </template>
      <template v-else>
        <template v-if="!moonlight && status.phase === 'listening'">
          <p>一次性访问码</p><strong class="code">{{ status.pin }}</strong>
        </template>
        <p>{{ status.control ? '已授权键鼠' : '仅观看' }} · {{ status.message }}</p>
        <form v-if="status.pairing" @submit.prevent="submitPhonePin">
          <label>手机 PIN <input v-model="phonePin" type="password" inputmode="numeric" autocomplete="off" maxlength="4" placeholder="四位数字"></label>
          <button class="active" :disabled="busy || !/^\d{4}$/.test(phonePin)">确认配对</button>
        </form>
        <p v-if="status.phase === 'connected'">{{ status.udp ? "UDP" : "TCP" }} · {{ status.hardware ? "GPU 硬编" : "OpenH264 软编" }} · {{ status.width }} × {{ status.height }} · 发送 {{ status.fps }} FPS · {{ (status.bytes * 8 / 1e6).toFixed(2) }} Mbps</p>
      </template>
      <button v-if="status.phase === 'idle'" class="active" :disabled="busy || !isTauri()" @click="startHost">开启共享</button>
      <button v-else class="stop" :disabled="busy" @click="stop">停止共享</button>
    </section>
    <section v-else>
      <h2>{{ phaseNames[status.phase] || '连接 Windows 电脑' }}</h2>
      <template v-if="status.phase === 'idle'">
        <p>输入被控端的 IPv4 或 Tailscale 设备名和六位访问码。启用 MagicDNS 后可用短名或完整的 .ts.net 域名。</p>
        <label>目标地址 <input v-model.trim="ip" placeholder="game-pc 或 192.168.1.20" spellcheck="false" autocomplete="off"></label>
        <label>访问码 <input v-model.trim="pin" type="password" maxlength="6" inputmode="numeric" pattern="[0-9]{6}" placeholder="六位数字"></label>
        <label>码率上限 <select v-model.number="mbps">
          <option v-for="rate in [1, 2, 5, 10, 20]" :key="rate" :value="rate">{{ rate }} Mbps</option>
        </select></label>
        <button class="active" :disabled="busy || !ip || pin.length !== 6 || !isTauri()" @click="connect">连接桌面</button>
      </template>
      <template v-else-if="status.phase !== 'connected'">
        <p>{{ status.message }}</p>
        <button class="stop" :disabled="busy" @click="stop">取消连接</button>
      </template>
      <template v-else>
        <div class="toolbar">
          <span>{{ status.control ? '键鼠已授权：点击画面操作' : '仅观看模式' }} · 解码 {{ status.fps }} / 绘制 {{ drawnFps }} FPS · {{ status.udp ? "UDP" : "TCP" }} {{ (status.bytes * 8 / 1e6).toFixed(2) }} Mbps</span>
          <button class="stop" @click="stop">断开连接</button>
        </div>
        <small v-if="status.kbps">往返 {{ status.rtt }} ms · 目标 {{ (status.kbps / 1000).toFixed(2) }} Mbps
          <template v-if="status.udp"> · 已修复 {{ status.repaired }} 个分片 · 丢弃 {{ status.dropped }} 帧</template>
        </small>
        <canvas v-if="hasFrame" ref="viewer" class="viewer" aria-label="远程电脑桌面" draggable="false" tabindex="0"
          @blur="releaseInput" @mousemove="onMove" @mousedown="onButton($event, true)" @mouseup="onButton($event, false)" @contextmenu.prevent
          @wheel.prevent="onWheel" @keydown="onKey" @keyup="onKey" />
        <p v-else>已连接，等待第一帧桌面画面…</p>
      </template>
      <p role="status" v-if="status.phase === 'idle' && status.message">{{ status.message }}</p>
    </section>
    <footer>本机显示器　{{ displays }} <button v-if="isTauri()" @click="refresh">重新检测</button></footer>
  </main>
</template>

<style>
body{margin:0;background:#0e1521;color:#edf4fc;font:16px 'Microsoft YaHei',sans-serif}
main{max-width:760px;margin:auto;padding:4vh 5vw}
main.desktop{max-width:1180px}
header,footer{display:flex;justify-content:space-between;align-items:center}
b{color:#6ae3ca;font-size:22px}h1{margin:22px 0}
nav,.toolbar{display:flex;justify-content:space-between;align-items:center;gap:8px}
button,input,select{padding:11px 15px;border:0;border-radius:9px;background:#223148;color:inherit;font:inherit}button{cursor:pointer}
.active{background:#6ae3ca;color:#10232a}.stop{background:#6e303b}button:disabled{opacity:.5;cursor:default}
section{margin:18px 0;padding:22px;background:#162234;border:1px solid #2d405a;border-radius:16px}
p,small,footer{color:#a7b9ce;font-size:14px}label{display:block;margin:10px 0}label input{margin-left:10px;width:230px}
label input[type=checkbox]{width:auto;margin:0 8px 0 0}.code{font-size:38px;letter-spacing:8px;user-select:all;color:#6ae3ca}
.viewer{display:block;width:100%;height:auto;margin-top:14px;border-radius:8px;outline:2px solid transparent;background:#080c13;user-select:none;touch-action:none}
.viewer:focus{outline-color:#6ae3ca}
</style>
