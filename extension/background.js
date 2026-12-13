/**
 * background.js —— 扩展的“接线员”（运行在浏览器后台 Service Worker 中）
 *
 * 它的职责只有两件事：
 * 1. 主动通过 WebSocket 连接本地 Python 程序（ws://127.0.0.1:8765）
 * 2. 收到 Python 发来的 JSON 指令后，转发给当前打开的网页（content.js），再把结果传回 Python
 *
 * 注意：background.js 自己碰不到网页里的按钮和文字，必须靠 chrome.tabs.sendMessage 委托 content.js 去干活。
 */

const WS_URL = "ws://127.0.0.1:8765"; // 本地 Python 服务地址（127.0.0.1 表示仅限本机访问）
let ws = null;                        // 保存当前的 WebSocket 连接对象
let reconnectTimer = null;            // 断线重连定时器，防止重复创建多个连接

/**
 * 建立与本地 Python 的 WebSocket 连接
 * 无论你先开 Chrome 还是先开 Python，断线后每 2 秒会自动重试连接
 */
function connectToPython() {
  // 如果已经在连接中或已连接，就不重复连接
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
    return;
  }

  try {
    ws = new WebSocket(WS_URL);
  } catch (err) {
    scheduleReconnect();
    return;
  }

  // 连接成功回调
  ws.onopen = () => {
    console.log("[MiniAgent] 已连接到本地 Python:", WS_URL);
    // 刚连上时主动发一个 hello 消息，方便 Python 终端立刻打印提示
    safeSend({ type: "hello", client: "mini-chrome-agent" });
  };

  // 核心入口：每当收到本地 Python 发来的一条指令，就触发这里
  ws.onmessage = async (event) => {
    let req;
    try {
      req = JSON.parse(event.data); // 把 JSON 字符串还原成 JS 对象，例如 { id: 1, cmd: "observe" }
    } catch {
      return;
    }

    // 执行指令并拿到结果，然后把同一个 req.id 原样带回去，让 Python 知道这是哪条指令的回包
    const result = await handleCommand(req);
    safeSend({ id: req.id, ...result });
  };

  // 连接断开或出错时，2 秒后自动重连
  ws.onclose = () => {
    ws = null;
    scheduleReconnect();
  };
  ws.onerror = () => {
    // onerror 之后浏览器会自动触发 onclose，这里只需安静关闭即可
    ws?.close();
  };
}

/** 安排 2 秒后重新连接 Python */
function scheduleReconnect() {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connectToPython();
  }, 2000);
}

/** 安全发送 JSON 给 Python（只有在连接打开时才发，避免报错） */
function safeSend(obj) {
  if (ws && ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify(obj));
  }
}

/**
 * 等待指定标签页加载完成（status === "complete"），超过 timeoutMs 毫秒自动返回，避免卡死
 */
function waitTabLoaded(tabId, timeoutMs = 15000) {
  return new Promise((resolve) => {
    let finished = false;
    const done = () => {
      if (finished) return;
      finished = true;
      chrome.tabs.onUpdated.removeListener(onUpdated);
      clearTimeout(timer);
      resolve();
    };
    const onUpdated = (updatedTabId, changeInfo) => {
      if (updatedTabId === tabId && changeInfo.status === "complete") {
        done();
      }
    };
    chrome.tabs.onUpdated.addListener(onUpdated);
    chrome.tabs
      .get(tabId)
      .then((t) => {
        if (t && t.status === "complete") done();
      })
      .catch(() => {});
    const timer = setTimeout(done, timeoutMs);
  });
}

/**
 * 把指令路由到对应的处理逻辑：
 * - tabs / open_tab / close_tab / notify / goto：标签页或浏览器级操作，由 background.js 直接处理
 * - 其余指令（observe / collect_jobs / click / type / upload_image 等）：转发给目标标签页的 content.js
 *   如果指令里指定了 req.tab_id，则精准发给该标签页；否则默认发给当前激活标签页
 */
async function handleCommand(req) {
  try {
    // 指令 0：查询当前扩展版本信息
    if (req.cmd === "ext_info") {
      return {
        ok: true,
        ext_version: "0.3.1",
        extension_id: chrome.runtime.id
      };
    }

    // 指令 0.5：热重载当前扩展（无需手动打开 chrome://extensions 点击刷新）
    if (req.cmd === "reload_extension") {
      setTimeout(() => {
        try {
          chrome.runtime.reload();
        } catch {
          // 忽略重载瞬间的异常
        }
      }, 120);
      return { ok: true, message: "扩展将在 120ms 后自动重新加载并重连 WebSocket" };
    }

    // 指令 0.6：置顶指定标签页与所属窗口
    if (req.cmd === "focus_tab") {
      if (req.tab_id) {
        try {
          const updated = await chrome.tabs.update(req.tab_id, { active: true });
          if (updated?.windowId) {
            await chrome.windows.update(updated.windowId, { focused: true });
          }
          return { ok: true, tab_id: req.tab_id };
        } catch (err) {
          return { ok: false, error: String(err?.message || err) };
        }
      }
      return { ok: false, error: "缺少 tab_id 参数" };
    }

    // 指令 1：列出当前浏览器窗口的所有标签页
    if (req.cmd === "tabs") {
      const tabs = await chrome.tabs.query({ currentWindow: true });
      return {
        ok: true,
        tabs: tabs.map((t) => ({ id: t.id, active: t.active, title: t.title, url: t.url }))
      };
    }

    // 指令 2：在新标签页打开指定网址（用于在不破坏列表页的情况下打开单个岗位详情）
    if (req.cmd === "open_tab") {
      if (!req.url) return { ok: false, error: "缺少 url 参数" };
      const tab = await chrome.tabs.create({ url: req.url, active: req.active !== false });
      await waitTabLoaded(tab.id, req.timeout_ms || 15000);
      return { ok: true, tab_id: tab.id, url: req.url };
    }

    // 指令 3：关闭指定标签页（若未传 tab_id，则关闭当前激活标签页）
    if (req.cmd === "close_tab") {
      let targetId = req.tab_id;
      if (!targetId) {
        const [activeTab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
        targetId = activeTab?.id;
      }
      if (!targetId) return { ok: false, error: "未找到可关闭的标签页" };
      await chrome.tabs.remove(targetId);
      return { ok: true, message: `已关闭标签页 ${targetId}` };
    }

    // 指令 4：发送浏览器桌面通知并置顶目标标签页与所属窗口（检测到风控验证时提醒用户手动处理）
    if (req.cmd === "notify") {
      if (req.tab_id) {
        try {
          const updated = await chrome.tabs.update(req.tab_id, { active: true });
          if (updated?.windowId) {
            await chrome.windows.update(updated.windowId, { focused: true });
          }
        } catch {
          // 忽略标签页已关闭的情况
        }
      }
      // 1x1 透明 PNG DataURL，Chrome notifications API 要求必须提供 iconUrl
      const iconUrl =
        "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
      chrome.notifications.create({
        type: "basic",
        iconUrl,
        title: req.title || "Mini Chrome Agent 需要人工验证",
        message: req.message || "当前页面未检测到预期元素，请在浏览器完成验证后等待脚本自动继续。",
        priority: 2
      });
      return { ok: true };
    }

    // 确定目标标签页：优先使用指定的 req.tab_id，否则取当前激活标签页
    let tab;
    if (req.tab_id) {
      tab = await chrome.tabs.get(req.tab_id);
    } else {
      const [activeTab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
      tab = activeTab;
    }

    if (!tab || !tab.id) {
      return { ok: false, error: "没找到目标 Chrome 标签页，请先点一下浏览器窗口。" };
    }

    // 指令 5：让目标标签页跳转到指定网址
    if (req.cmd === "goto") {
      if (!req.url) return { ok: false, error: "缺少 url 参数" };
      await chrome.tabs.update(tab.id, { url: req.url });
      await waitTabLoaded(tab.id, req.timeout_ms || 15000);
      return { ok: true, tab_id: tab.id, message: `已跳转到 ${req.url}` };
    }

    // Chrome 内部页面（如设置页、扩展管理页）受浏览器安全策略保护，禁止注入脚本
    if (!tab.url || tab.url.startsWith("chrome://") || tab.url.startsWith("edge://")) {
      return {
        ok: false,
        error: `当前标签页是浏览器内部页面（${tab.url || "未知"}），无法读取内容。请切到一个普通网页再试。`
      };
    }

    // 网页级指令转发给目标标签页里的 content.js
    return await sendToContentScript(tab.id, req);
  } catch (err) {
    return { ok: false, error: String(err?.message || err) };
  }
}

/**
 * 向指定标签页的 content.js 发送消息
 * 贴心兜底：如果这个网页是在“加载扩展之前”就打开的，content.js 还没注入进去，
 * 这里会自动补注入一次 content.js 再重试，省去手动刷新网页的麻烦。
 */
async function sendToContentScript(tabId, req) {
  try {
    return await chrome.tabs.sendMessage(tabId, req);
  } catch (err) {
    // 典型报错 "Could not establish connection. Receiving end does not exist."
    // 说明目标页面还没加载 content.js，立即动态注入一次
    await chrome.scripting.executeScript({
      target: { tabId },
      files: ["content.js"]
    });
    return await chrome.tabs.sendMessage(tabId, req);
  }
}

/**
 * 在页面 MAIN world 将智联 div.job-card 的 Vue job 属性同步到 DOM data-zl-* 属性，
 * 供隔离世界的 content.js 直接读取完整岗位名、公司名、薪资与唯一 jobNumber（即使标签页未激活）。
 */
async function annotateZhilianCardsInMainWorld(tabId) {
  try {
    const results = await chrome.scripting.executeScript({
      target: { tabId },
      world: "MAIN",
      func: () => {
        const cards = document.querySelectorAll("div.job-card");
        let count = 0;
        for (const card of cards) {
          const v = card.__vue__;
          const j = v && v._props ? v._props.job : null;
          if (!j) continue;
          if (j.number) card.dataset.zlId = String(j.number).trim();
          else if (j.jobId) card.dataset.zlId = String(j.jobId).trim();
          if (j.name) card.dataset.zlTitle = String(j.name).trim();
          if (j.companyName) card.dataset.zlCompany = String(j.companyName).trim();
          if (j.salary60 || j.salaryReal) {
            card.dataset.zlSalary = String(j.salary60 || j.salaryReal || "").trim();
          }
          const area = [j.workCity, j.cityDistrict, j.streetName].filter(Boolean).join(" ");
          if (area) card.dataset.zlArea = area;
          count += 1;
        }
        return count;
      }
    });
    return { ok: true, annotated: results?.[0]?.result || 0 };
  } catch (err) {
    return { ok: false, error: String(err?.message || err) };
  }
}

// 接收 content.js 发来的内部请求（如智联卡片 Vue 数据同步）
chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (msg && msg.internal === "annotate_zhilian" && sender?.tab?.id) {
    annotateZhilianCardsInMainWorld(sender.tab.id)
      .then((res) => sendResponse(res))
      .catch((err) => sendResponse({ ok: false, error: String(err?.message || err) }));
    return true;
  }
  return false;
});

/**
 * 保活心跳（非常关键的 Chrome MV3 知识点）：
 * Chrome 的后台 Service Worker 如果 30 秒没活动就会自动休眠，导致 WebSocket 断开。
 * 每 20 秒发一个极轻量的 ping 包，既能保活连接，又不消耗任何页面资源。
 */
setInterval(() => {
  if (ws && ws.readyState === WebSocket.OPEN) {
    safeSend({ type: "ping" });
  } else {
    connectToPython();
  }
}, 20000);

// 扩展启动时立即尝试连接本地 Python
connectToPython();
