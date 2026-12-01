const { app, BrowserWindow, Menu, Notification, shell, session, ipcMain } = require('electron');
const { autoUpdater } = require('electron-updater');
const path = require('path');
const fs = require('fs');
const { execFile } = require('child_process');


// AppImage на части Linux-систем падает из-за SUID sandbox, поэтому
// отключаем песочницу Chromium только на Linux. Это нужно задать ДО
// app.whenReady().
// ВАЖНО: флаг 'disable-dev-shm-usage' убран намеренно. Он заставлял
// Chromium создавать разделяемую память в /tmp вместо /dev/shm, из-за чего
// на ряде систем окно оставалось чёрным.
if (process.platform === 'linux') {
  app.commandLine.appendSwitch('no-sandbox');
}

// Один экземпляр на профиль. Второй запущенный экземпляр с тем же профилем не может
// записывать данные (localStorage), поэтому в нём пропадали вход и ключ шифрования.
// Для проверки двух аккаунтов одновременно запускайте второй экземпляр с отдельным
// профилем: --user-data-dir=/путь/к/другой/папке
const gotSingleInstanceLock = app.requestSingleInstanceLock();
if (!gotSingleInstanceLock) {
  app.quit();
} else {
  app.on('second-instance', () => {
    const existing = BrowserWindow.getAllWindows()[0];
    if (existing) {
      if (existing.isMinimized()) existing.restore();
      existing.focus();
    }
  });
}
 
// --- установка в постоянное место + ярлык (только AppImage на Linux) ---
// При первом запуске AppImage копирует себя в ~/.local/share/fnlink/
// (папка скрытая, потому что ~/.local начинается с точки), создаёт там
// ярлык для меню и иконку. Дальше ярлык запускает именно эту копию, она же
// обновляется автообновлением. Исходный скачанный файл не трогаем.
// Отключить всё это: запустить с переменной FNLINK_NO_INSTALL=1.
function compareVersions(a, b) {
  const pa = String(a).split('.').map(Number);
  const pb = String(b).split('.').map(Number);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] || 0) - (pb[i] || 0);
    if (d !== 0) return d;
  }
  return 0;
}
 
async function integrateWithDesktop() {
  const running = process.env.APPIMAGE;
  if (process.platform !== 'linux' || !running) return;
  if (process.env.FNLINK_NO_INSTALL) return;
 
  try {
    const dataHome =
      process.env.XDG_DATA_HOME || path.join(app.getPath('home'), '.local', 'share');
    const installDir = path.join(dataHome, 'fnlink');
    const installed = path.join(installDir, 'FNLink.AppImage');
    const versionFile = path.join(installDir, 'version.txt');
    const desktopDir = path.join(dataHome, 'applications');
    const iconDir = path.join(dataHome, 'icons');
    const desktopFile = path.join(desktopDir, 'fnlink.desktop');
    const iconFile = path.join(iconDir, 'fnlink.png');
    const marker = path.join(app.getPath('userData'), 'desktop-integrated');
 
    // 1. Постоянная копия AppImage
    let target = running;
    if (path.resolve(running) === path.resolve(installed)) {
      // уже запущены из постоянного места (в т.ч. после автообновления)
      fs.writeFileSync(versionFile, app.getVersion());
    } else {
      let installedVersion = null;
      if (fs.existsSync(installed) && fs.existsSync(versionFile)) {
        installedVersion = fs.readFileSync(versionFile, 'utf8').trim();
      }
      // копируем, если копии нет или запущенная версия новее
      if (!installedVersion || compareVersions(app.getVersion(), installedVersion) > 0) {
        await fs.promises.mkdir(installDir, { recursive: true });
        const tmp = installed + '.tmp';
        await fs.promises.copyFile(running, tmp);
        await fs.promises.chmod(tmp, 0o755);
        await fs.promises.rename(tmp, installed);
        fs.writeFileSync(versionFile, app.getVersion());
      }
      target = installed;
    }
 
    // 2. Ярлык и иконка
    const execLine = `Exec="${target}" %U`;
 
    if (fs.existsSync(desktopFile)) {
      // ярлык уже есть: чиним только путь запуска, если он изменился
      const current = fs.readFileSync(desktopFile, 'utf8');
      if (!current.includes(execLine)) {
        fs.writeFileSync(desktopFile, current.replace(/^Exec=.*$/m, () => execLine));
      }
      return;
    }
 
    // ярлыка нет, но мы его уже создавали: пользователь удалил его сам
    if (fs.existsSync(marker)) return;
 
    fs.mkdirSync(desktopDir, { recursive: true });
    fs.mkdirSync(iconDir, { recursive: true });
 
    if (!fs.existsSync(iconFile)) {
      // readFileSync/writeFileSync, потому что иконка лежит внутри app.asar
      fs.writeFileSync(iconFile, fs.readFileSync(path.join(__dirname, 'assets', 'icon.png')));
    }
 
    fs.writeFileSync(
      desktopFile,
      [
        '[Desktop Entry]',
        'Type=Application',
        'Name=FNLink',
        'Comment=Микро-мессенджер',
        execLine,
        `Icon=${iconFile}`,
        'Terminal=false',
        'Categories=Network;InstantMessaging;',
        'StartupWMClass=FNLink',
        '',
      ].join('\n')
    );
 
    fs.mkdirSync(path.dirname(marker), { recursive: true });
    fs.writeFileSync(marker, '1');
 
    execFile('update-desktop-database', [desktopDir], () => {});
  } catch (err) {
    console.error('Не удалось установить ярлык/копию:', err);
  }
}
 
// --- автообновление через GitHub Releases ---
autoUpdater.autoDownload = true;
autoUpdater.autoInstallOnAppQuit = true; // поставится при следующем закрытии
 
autoUpdater.on('error', (err) => {
  console.error('Автообновление: ошибка', err);
});
 
autoUpdater.on('update-available', (info) => {
  console.log('Автообновление: найдена версия', info.version, '— скачиваю...');
});
 
autoUpdater.on('update-downloaded', (info) => {
  console.log('Автообновление: версия', info.version, 'скачана');
  if (Notification.isSupported()) {
    new Notification({
      title: 'Обновление готово',
      body: `Версия ${info.version} скачана и установится при следующем перезапуске приложения.`,
    }).show();
  }
});
 
function createWindow() {
  const win = new BrowserWindow({
    width: 980,
    height: 640,
    minWidth: 720,
    minHeight: 480,
    backgroundColor: '#14161a',
    title: `Микро-мессенджер v${app.getVersion()}`,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      // OS-песочница рендерера отключена: на части Linux-систем (AppImage)
      // она ломает создание shared memory, рендерер падает и окно чёрное.
      // Изоляция остаётся за contextIsolation: true и nodeIntegration: false.
      sandbox: process.platform !== 'linux', // на Linux (AppImage) остаётся выключенной, см. комментарий выше
      autoplayPolicy: 'no-user-gesture-required', 
    },
  });
 
  Menu.setApplicationMenu(null); // убираем стандартное меню File/Edit/View
 
  // <title> из index.html иначе перезапишет заголовок и версия пропадёт.
  win.on('page-title-updated', (event) => event.preventDefault());
 
  // Диагностика: если окно снова окажется пустым, причина будет в терминале.
  win.webContents.on('render-process-gone', (event, details) => {
    console.error('render gone', details);
  });
  win.webContents.on('did-fail-load', (event, code, desc, url) => {
    console.error('load fail', code, desc, url);
  });
  win.webContents.on('console-message', (event, level, message) => {
    console.log('RENDERER:', message);
  });
 
  // Окно приложения не должно уходить на чужие страницы: ссылки http(s)
  // открываем в обычном браузере, остальные переходы запрещаем.
  win.webContents.setWindowOpenHandler(({ url }) => {
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
  win.webContents.on('will-navigate', (event, url) => {
    if (url.startsWith('file:')) return; // перезагрузка своей страницы
    event.preventDefault();
    if (/^https?:\/\//i.test(url)) shell.openExternal(url);
  });

  win.loadFile(path.join(__dirname, 'index.html'));
 
  // Без системного меню пропадает и шорткат для DevTools — возвращаем вручную.
  win.webContents.on('before-input-event', (event, input) => {
    const isDevToolsShortcut =
      input.control && input.shift && input.key.toLowerCase() === 'i';
    if (isDevToolsShortcut) {
      win.webContents.toggleDevTools();
    }
  });
}

// Уведомления из рендерера: создаём Notification в main процессе,
// чтобы клик мог сфокусировать окно.
const activeNotifications = new Map(); // chatId -> Notification

ipcMain.on('fnlink-notify', (_event, payload) => {
  if (!Notification.isSupported()) return;

  const chatId = payload.id || 'default';

  // Если для этого чата уже висит уведомление — закрываем его, чтобы заменить на новое
  if (activeNotifications.has(chatId)) {
    const old = activeNotifications.get(chatId);
    old.close();
    activeNotifications.delete(chatId);
  }

  // Создаём уведомление
  const n = new Notification({
    title: payload.title || 'FNLink',
    body: payload.body || '',
    icon: path.join(__dirname, 'assets', 'icon.png'),
    silent: true, // <--- На Linux звук играется в renderer.js. Здесь отключаем системный.
  });

  // Обработка клика по уведомлению
  n.on('click', () => {
    const win = BrowserWindow.getAllWindows()[0];
    if (win) {
      if (win.isMinimized()) win.restore();
      win.show();
      win.focus();
      win.webContents.send('fnlink-notification-click', payload.chat || '');
    }
  });

  // Очищаем память, когда уведомление закрывается (вручную или автоматически)
  n.on('close', () => {
    activeNotifications.delete(chatId);
  });

  // Сохраняем в память и показываем
  activeNotifications.set(chatId, n);
    // Играем звук через системный плеер Linux (обходит блокировку браузера)
    // Проигрываем звук (пробуем paplay, если его нет — aplay)
  // В собранном приложении (app.isPackaged) звук лежит в resources,
  // а при запуске через npm start — рядом с main.js
  const soundPath = app.isPackaged 
    ? path.join(process.resourcesPath, 'notification.wav')
    : path.join(__dirname, 'notification.wav');

  
  if (process.platform === 'win32') {
    // Windows: используем встроенный PowerShell
    const psCommand = `(New-Object Media.SoundPlayer "${soundPath}").PlaySync()`;
    execFile('powershell', ['-c', psCommand], (err) => {
      if (err) console.error('Звук не проигран (Windows):', err.message);
    });
  } else {
    // Linux и macOS: пробуем paplay, затем aplay
    execFile('paplay', [soundPath], (err) => {
      if (err) {
        execFile('aplay', [soundPath], (err2) => {
          if (err2) console.error('Звук не проигран (Linux):', err2.message);
        });
      }
    });
  }
  n.show();
});

// Windows: без AppUserModelID уведомления могут не показываться
if (process.platform === 'win32') {
  app.setAppUserModelId('com.fnlink.app');
}


app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');
app.whenReady().then(() => {
  if (!gotSingleInstanceLock) return; // это лишний экземпляр, он закрывается
  // Права для страницы: только уведомления и копирование в буфер обмена,
  // всё остальное (камера, геолокация и т. п.) запрещено.
  const allowedPermissions = new Set(['notifications', 'clipboard-sanitized-write']);
  session.defaultSession.setPermissionRequestHandler((wc, permission, callback) => {
    callback(allowedPermissions.has(permission));
  });
  session.defaultSession.setPermissionCheckHandler((wc, permission) =>
    allowedPermissions.has(permission)
  );

  createWindow();
  integrateWithDesktop(); // копирование идёт в фоне, окно не ждёт
 
  // Тихая проверка обновлений; ошибка не должна влиять на окно.
  if (app.isPackaged) {
    autoUpdater.checkForUpdates().catch((err) => {
      console.error('Автообновление: не удалось проверить', err);
    });
  }
 
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});
 
// Вход и ключ шифрования лежат в localStorage. Chromium пишет его на диск с задержкой и
// может потерять записи, если приложение закрыли сразу после входа. Поэтому сбрасываем
// данные на диск каждые 5 секунд и перед выходом.
function flushStorage() {
  try {
    require('electron').session.defaultSession.flushStorageData();
  } catch (err) {
    console.error('flushStorageData:', err.message);
  }
}
app.whenReady().then(() => {
  setInterval(flushStorage, 5000);
});
let quitFlushed = false;
app.on('before-quit', (event) => {
  if (quitFlushed) return;
  quitFlushed = true;
  event.preventDefault(); // даём сбросу на диск закончиться и выходим заново
  flushStorage();
  setTimeout(() => app.quit(), 500);
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') app.quit();
});
