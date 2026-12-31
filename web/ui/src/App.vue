<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { invoke, isTauri } from '@tauri-apps/api/core'

const host = ref(false)
const displays = ref('等待检测')
async function refresh() {
  if (!isTauri()) {
    displays.value = '请在桌面端检测'
    return
  }
  try {
    displays.value = (await invoke<number>('display_count')) + ' 台'
  } catch {
    displays.value = '检测失败'
  }
}
const phase = ref('idle')
const ip = ref('')
const pin = ref('')
const control = ref(false)
const ips = ref<string[]>([])
const message = ref('')
const busy = ref(false)
const labels: Record<string,string> = {
  starting:'正在启动主机…', host:'共享已开启 · 等待连接', connected:'远程设备已连接',
  pin:'收到配对请求', pair:'正在配对 · 查看 Moonlight 窗口', stream:'已启动 Moonlight · 请查看串流窗口'
}
async function action(command:string, mode = '') {
  if (busy.value) return
  busy.value = true
  message.value = ''
  try {
    if (command === 'start') {
      await invoke(command, {mode, ip:ip.value, control:control.value})
      phase.value = mode === 'host' ? 'starting' : mode
    } else if (command === 'submit_pin') {
      await invoke(command, {pin:pin.value})
      message.value = '已提交，请在控制端确认配对结果。'
      phase.value = 'host'
    } else {
      await invoke('stop')
      phase.value = 'idle'
      control.value = false
    }
  } catch (e) {message.value = String(e)}
  finally {pin.value = ''; busy.value = false}
}
onMounted(async () => {
  await refresh()
  if (!isTauri()) return
  ips.value = await invoke<string[]>('addresses')
  const poll = async () => {
    if (!busy.value) {
      busy.value = true
      try {
        const next = await invoke<string>('status')
        if (next === 'ended') {
          message.value = phase.value === 'pair' ? '配对窗口已关闭。确认配对成功后，点击连接桌面。' : '串流组件已退出。'
          phase.value = 'idle'
        } else phase.value = next
      } catch(e) {message.value = String(e); phase.value = 'idle'}
      finally {busy.value = false}
    }
    setTimeout(poll, 1000)
  }
  void poll()
})
</script>

<template>
  <main>
    <header><b>◩　LinkPlay</b><small>{{ isTauri() ? '桌面端' : '浏览器预览' }} · 0.1.0</small></header>
    <h1>远程桌面</h1>
    <nav>
      <button :disabled="phase !== 'idle' || busy" :class="{active: !host}" @click="host = false">控制其他设备</button>
      <button :disabled="phase !== 'idle' || busy" :class="{active: host}" @click="host = true">允许被控</button>
    </nav>
    <section>
      <h2>{{ labels[phase] || (host ? '共享本机桌面' : '连接 Windows 电脑') }}</h2>
      <template v-if="host">
        <p>本机 IPv4　<strong>{{ ips.join('　') || '请通过 ipconfig 查看' }}</strong></p>
        <p>仅在可信网络使用。共享默认屏幕，已配对设备在本次共享期间可重复连接。停止共享后需重新配对。</p>
        <label v-if="phase === 'idle'"><input type="checkbox" v-model="control">允许远程键盘和鼠标操作</label>
        <p v-else>{{ control ? '已允许键鼠操作' : '仅观看' }} · 关闭共享可立即断开</p>
        <form v-if="phase === 'pin'" @submit.prevent="action('submit_pin')">
          <input v-model="pin" type="password" inputmode="numeric" maxlength="4" pattern="[0-9]{4}" required placeholder="控制端的四位 PIN">
          <button class="active" :disabled="busy">确认配对</button>
        </form>
        <div v-if="phase === 'idle'"><button class="active" :disabled="busy || !isTauri()" @click="action('start','host')">开启共享</button></div>
      </template>
      <template v-else>
        <p>对方开启共享后，输入其 IPv4 地址。配对会刷新内置客户端的设备列表。将四位 PIN 告诉对方，成功后关闭提示，再连接桌面。</p>
        <input aria-label="目标 IPv4" v-model.trim="ip" placeholder="例如 192.168.1.20" :disabled="phase !== 'idle'">
        <nav v-if="phase === 'idle'">
          <button class="active" :disabled="busy || !ip || !isTauri()" @click="action('start','pair')">配对设备</button>
          <button :disabled="busy || !ip || !isTauri()" @click="action('start','stream')">连接桌面</button>
        </nav>
      </template>
      <button v-if="phase !== 'idle'" class="stop" :disabled="busy" @click="action('stop')">{{ host ? '停止共享' : '断开 / 取消' }}</button>
      <p role="status" v-if="message">{{ message }}</p>
    </section>
    <footer>本机显示器　{{ displays }} <button v-if="isTauri()" @click="refresh">重新检测</button></footer>
  </main>
</template>

<style>
body{margin:0;background:#0e1521;color:#edf4fc;font:16px 'Microsoft YaHei',sans-serif}
main{max-width:760px;margin:auto;padding:5vw}
header,footer{display:flex;justify-content:space-between;align-items:center}
b{color:#6ae3ca;font-size:22px}
h1{margin-top:48px}
nav{display:flex;gap:8px}
button,input{padding:12px 16px;border:0;border-radius:9px;background:#223148;color:inherit;font:inherit}
button{cursor:pointer}
.active{background:#6ae3ca;color:#10232a}
section{margin:20px 0;padding:24px;background:#162234;border:1px solid #2d405a;border-radius:16px}
p,small,footer{color:#a7b9ce;font-size:14px}
input{margin:10px;max-width:80%}
button:disabled{opacity:.55;cursor:default}
.stop{background:#6e303b;margin-top:12px}
strong{color:#6ae3ca;user-select:all}
input:not([type=checkbox]){margin:6px 10px 16px 0;width:240px}
h1{margin:22px 0}main{padding:4vh 5vw}
</style>
