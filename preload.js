const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('fnlinkNative', {
  // Показать уведомление; main процесс сам создаст Notification и повесит клик
  notify: (payload) => ipcRenderer.send('fnlink-notify', payload),
  // Подписаться на клик по уведомлению (рендерер может открыть нужный чат)
  onNotificationClick: (cb) => {
    ipcRenderer.on('fnlink-notification-click', (_event, chat) => cb(chat));
  },
});
