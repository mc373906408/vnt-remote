import { createApp } from 'vue';
import App from './App.vue';
import './style.css';
// 挂载前应用持久化的主题，避免首帧闪色
import './services/theme';
import { configureRemoteAdapters } from './services/remote';
import { desktopSession, desktopDisplay } from './services/remote-desktop';

configureRemoteAdapters(desktopSession, desktopDisplay);
createApp(App).mount('#app');
