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
onMounted(refresh)
</script>

<template>
  <main>
    <header><b>◩　LinkPlay</b><small>{{ isTauri() ? '桌面端' : '浏览器预览' }} · 0.1.0</small></header>
    <h1>远程桌面</h1>
    <nav>
      <button :class="{active: !host}" @click="host = false">控制其他设备</button>
      <button :class="{active: host}" @click="host = true">允许被控</button>
    </nav>
    <section>
      <h2>{{ host ? '本机共享已关闭' : '连接到另一台电脑' }}</h2>
      <p>{{ host ? '当前版本不会采集或共享屏幕。' : '计划支持局域网、Tailscale 和 ZeroTier。' }}</p>
      <label v-if="!host">目标地址 <input placeholder="IP 或主机名" disabled></label>
      <p>开发预览版 · 远程连接尚未开放</p>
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
</style>
