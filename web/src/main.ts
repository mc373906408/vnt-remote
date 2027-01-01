import { createApp } from 'vue';
import init from './generated/vnt_keymap';
import App from './App.vue';
import './style.css';
init()
  .then(() => createApp(App).mount('#app'))
  .catch(() => {
    document.getElementById('app')!.textContent = '键盘映射组件加载失败，请刷新页面。';
  });
