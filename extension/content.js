/**
 * content.js —— Chrome 扩展注入网页的脚本
 *
 * 运行在浏览器的隔离世界（Isolated World）中：
 * - 与当前网页共享同一棵 DOM 树，可以实现元素定位、滚动、点击、输入、上传文件与静态快照导出；
 * - JS 全局作用域与网页隔离，网页脚本无法读取这里的 refMap 等变量，也不需要打开 F12。
 */

(() => {
  // 防重复加载守卫：如果 background.js 动态补注入过一次，避免重复注册监听器
  if (window.__MINI_CHROME_AGENT_LOADED__) return;
  window.__MINI_CHROME_AGENT_LOADED__ = true;

  // 内存映射表：保存 "@e1" -> 真实 DOM 节点对象，供 click / type 直接取用
  const refMap = new Map();
  // 缓存最近一次 observe 扫描得到的元素列表（包含坐标），供 snapshot 导出遮罩使用
  let lastObservedElements = [];

  /** 异步等待指定毫秒数 */
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  /**
   * 判断一个 DOM 元素在屏幕上是否真的可见
   * 过滤掉隐藏菜单、宽高为 0 的占位节点
   */
  function isElementVisible(el) {
    const style = window.getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }

  /**
   * 提取元素上最能代表它含义的简短文字
   * 优先级：可见文本 > aria-label > placeholder > title > value > 父元素 aria-label/title
   */
  function getElementLabel(el) {
    const raw =
      el.innerText ||
      el.getAttribute("aria-label") ||
      el.getAttribute("placeholder") ||
      el.getAttribute("title") ||
      el.value ||
      el.parentElement?.getAttribute("aria-label") ||
      el.parentElement?.getAttribute("title") ||
      "";
    return raw.replace(/\s+/g, " ").trim().slice(0, 50);
  }

  /**
   * 动作 1：observe（观察当前页面可交互元素）
   * limit 默认 200（传入 <= 0 表示不限制数量）。
   * 特殊处理：保留隐藏的 <input type="file">（如聊天栏“发送图片”按钮内部的文件上传控件），
   *          如果它本身宽高为 0，则用其可见父容器的坐标供 preview 遮罩定位。
   */
  function handleObserve(limit = 200) {
    refMap.clear();

    const selector = [
      "a",
      "button",
      "input",
      "textarea",
      "select",
      '[role="button"]',
      '[role="link"]',
      '[contenteditable="true"]',
      "div.btn-sendimg",
      '[aria-label="发送图片"]'
    ].join(", ");

    const nodes = document.querySelectorAll(selector);
    const elements = [];

    for (const el of nodes) {
      if (limit > 0 && elements.length >= limit) break;

      const tag = el.tagName.toLowerCase();
      const inputType = tag === "input" ? (el.getAttribute("type") || "text").toLowerCase() : "";
      const isFileInput = tag === "input" && inputType === "file";

      // 除 <input type="file"> 外，其余不可见元素一律跳过
      if (!isFileInput && !isElementVisible(el)) continue;

      const label = getElementLabel(el);

      // 过滤“既没有文字、又不是输入类控件”的无语义空元素
      if (!label && !["input", "textarea", "select"].includes(tag) && !el.isContentEditable) {
        continue;
      }

      const ref = `@e${elements.length + 1}`;
      refMap.set(ref, el);

      // 读取元素坐标；如果文件输入框本身隐藏（宽高为 0），则取其父容器坐标
      let r = el.getBoundingClientRect();
      if ((r.width === 0 || r.height === 0) && el.parentElement) {
        r = el.parentElement.getBoundingClientRect();
      }

      elements.push({
        ref,
        tag: inputType ? `${tag}[${inputType}]` : tag,
        text: label || "(无文字)",
        href: tag === "a" ? el.getAttribute("href") || "" : "",
        rect: {
          left: Math.round(r.left + window.scrollX),
          top: Math.round(r.top + window.scrollY),
          width: Math.round(r.width),
          height: Math.round(r.height)
        }
      });
    }

    lastObservedElements = elements;

    return {
      ok: true,
      title: document.title,
      url: location.href,
      count: elements.length,
      elements
    };
  }

  /**
   * 动作 1.5：snapshot（导出离线静态 HTML 快照）
   * 在内存中克隆 DOM 树，不修改原网页任何节点；移除脚本标签并补充 <base href>。
   */
  function handleSnapshot(limit = 200) {
    if (lastObservedElements.length === 0) {
      handleObserve(limit);
    }

    const clone = document.documentElement.cloneNode(true);
    clone.querySelectorAll('script, noscript, meta[http-equiv="refresh" i]').forEach((node) => {
      node.remove();
    });

    let head = clone.querySelector("head");
    if (!head) {
      head = document.createElement("head");
      clone.insertBefore(head, clone.firstChild);
    }
    head.querySelectorAll("base").forEach((b) => b.remove());
    const base = document.createElement("base");
    base.setAttribute("href", location.href);
    head.insertBefore(base, head.firstChild);

    return {
      ok: true,
      title: document.title,
      url: location.href,
      html: "<!DOCTYPE html>\n" + clone.outerHTML,
      elements: lastObservedElements
    };
  }

  /**
   * 解码 Boss 直聘薪资自定义混淆字体（Private Use Area 码点 U+E031..U+E03A 及 U+E8F0..U+E8F9）
   * 避免采集到终端/数据库后显示为乱码方块
   */
  function decodeBossSalary(raw) {
    if (!raw) return "";
    let out = "";
    for (const ch of raw) {
      const code = ch.codePointAt(0);
      if (code >= 0xe031 && code <= 0xe03a) {
        out += String(code - 0xe031);
      } else if (code >= 0xe8f0 && code <= 0xe8f9) {
        out += String(code - 0xe8f0);
      } else if (code >= 0xe000 && code <= 0xf8ff) {
        // 丢弃其他无法直接渲染的私有区占位字符
      } else {
        out += ch;
      }
    }
    return out.replace(/\s+/g, " ").trim();
  }

  /**
   * 从当前 DOM 中提取已加载的岗位卡片信息，按详情页 URL 去重写入 Map
   */
  function scanJobsIntoMap(jobMap) {
    // 优先匹配 BOSS 直聘岗位卡片（参考 Get_jobs Locators.java）
    const cards = document.querySelectorAll("li.job-card-box, li.job-card-wrapper");
    if (cards.length > 0) {
      for (const card of cards) {
        const linkEl = card.querySelector('a.job-name, a[href*="/job_detail/"]');
        if (!linkEl) continue;
        const rawHref = linkEl.getAttribute("href");
        if (!rawHref) continue;

        let fullUrl;
        try {
          fullUrl = new URL(rawHref, location.origin).href;
        } catch {
          continue;
        }
        // 去掉 URL 查询参数中的临时跟踪字段做稳定去重键（保留核心路径 /job_detail/xxx.html）
        const dedupKey = fullUrl.split("?")[0];
        if (jobMap.has(dedupKey)) continue;

        const jobName = (linkEl.innerText || "").replace(/\s+/g, " ").trim();
        const companyEl = card.querySelector("span.boss-name, .company-name a, .company-name");
        const salaryEl = card.querySelector("span.job-salary, span.salary");
        const areaEl = card.querySelector("span.company-location, .job-area");

        jobMap.set(dedupKey, {
          url: fullUrl,
          title: jobName || "(未命名岗位)",
          company: companyEl ? companyEl.innerText.replace(/\s+/g, " ").trim() : "",
          salary: salaryEl ? decodeBossSalary(salaryEl.innerText) : "",
          area: areaEl ? areaEl.innerText.replace(/\s+/g, " ").trim() : ""
        });
      }
      return;
    }

    // 兜底逻辑：直接扫描页面上所有指向 /job_detail/ 的链接
    const links = document.querySelectorAll('a[href*="/job_detail/"]');
    for (const a of links) {
      const rawHref = a.getAttribute("href");
      if (!rawHref) continue;
      let fullUrl;
      try {
        fullUrl = new URL(rawHref, location.origin).href;
      } catch {
        continue;
      }
      const dedupKey = fullUrl.split("?")[0];
      if (jobMap.has(dedupKey)) continue;
      jobMap.set(dedupKey, {
        url: fullUrl,
        title: (a.innerText || "").replace(/\s+/g, " ").trim() || "(未命名岗位)",
        company: "",
        salary: "",
        area: ""
      });
    }
  }

  /**
   * 动作 1.8：collect_jobs（对应终端命令 observe -n 50）
   * 通过 window.scrollBy 向下滚动页面，边滚边去重采集岗位；
   * 达到 targetCount 立即停止，或连续 3 次滚动无位移且无新岗位时判定触底并停止。
   */
  async function handleCollectJobs(targetCount = 50, scrollPixels = 900, waitMs = 1200) {
    const jobMap = new Map();
    let stagnantRounds = 0; // 连续未增长的轮数（达到 3 轮认为已触底）
    const maxRounds = Math.max(targetCount * 3, 60); // 防止极端页面死循环

    scanJobsIntoMap(jobMap);

    for (let round = 0; round < maxRounds && jobMap.size < targetCount; round++) {
      const beforeY = window.scrollY;
      const beforeHeight = document.documentElement.scrollHeight;
      const beforeCount = jobMap.size;

      // 使用 window.scrollBy 滚动页面（与终端 scroll 命令方式一致）
      window.scrollBy({ top: scrollPixels, behavior: "smooth" });
      await sleep(waitMs);

      scanJobsIntoMap(jobMap);

      const afterY = window.scrollY;
      const afterHeight = document.documentElement.scrollHeight;
      const afterCount = jobMap.size;

      // 判断是否既没有新岗位、页面也无法继续向下滚动
      const noNewJobs = afterCount <= beforeCount;
      const cannotScrollMore =
        Math.abs(afterY - beforeY) < 5 && afterHeight <= beforeHeight;

      if (noNewJobs && cannotScrollMore) {
        stagnantRounds += 1;
        if (stagnantRounds >= 3) {
          break; // 连续 3 次触底无新增，停止滚动
        }
      } else {
        stagnantRounds = 0;
      }
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      reached_bottom: jobs.length < targetCount,
      jobs
    };
  }

  /**
   * 前程无忧 51job 岗位卡片解析（基于 we.51job.com/pc/search 真实 DOM）：
   * - 岗位名：span.jname.text-cut（含 title 属性）
   * - 薪资：span.sal.text-cut
   * - 公司名：span.cname.text-cut（公司主页链接在 a.comp[href*='jobs.51job.com/all/co']）
   * - 唯一 jobId：优先从 [sensorsdata] JSON 读取，避免同一公司多个岗位因共享 co*.html 链接产生去重碰撞
   * - 卡片直投按钮：button.btn.apply[trace-name="申请职位-职位下"]（文本为“投递”或“已申请”）
   */
  function extractJob51CardInfo(card) {
    const titleEl = card.querySelector("span.jname.text-cut, span.jname, .jname, [class*='jname']");
    const title = (
      (titleEl && (titleEl.getAttribute("title") || titleEl.innerText)) ||
      ""
    )
      .replace(/\s+/g, " ")
      .trim();

    const salaryEl = card.querySelector("span.sal.text-cut, span.sal, .sal, [class*='sal']");
    const salary = salaryEl ? (salaryEl.innerText || "").replace(/\s+/g, " ").trim() : "";

    const companyEl = card.querySelector("span.cname.text-cut, span.cname, .cname, [class*='cname']");
    const compAnchor = card.querySelector("a.comp[href], a[href*='jobs.51job.com/all/co'], a[href]");
    let company = (
      (companyEl && (companyEl.getAttribute("title") || companyEl.innerText)) ||
      ""
    )
      .replace(/\s+/g, " ")
      .trim();
    if (!company && compAnchor) {
      company = ((compAnchor.innerText || "").split(/\r?\n/)[0] || "")
        .replace(/\s+/g, " ")
        .trim();
    }

    let jobId = "";
    let sensorArea = "";
    const sensorEl = card.querySelector("[sensorsdata]") || (card.hasAttribute("sensorsdata") ? card : null);
    if (sensorEl) {
      const rawSensor = sensorEl.getAttribute("sensorsdata") || "";
      try {
        const parsed = JSON.parse(rawSensor);
        if (parsed.jobId !== undefined && parsed.jobId !== null) {
          jobId = String(parsed.jobId).trim();
        }
        if (parsed.jobArea) {
          sensorArea = String(parsed.jobArea).trim();
        }
      } catch {
        const m = rawSensor.match(/"jobId"\s*:\s*"?(\d+)"?/);
        if (m) jobId = m[1];
      }
    }

    const rawHref = compAnchor ? compAnchor.getAttribute("href") || "" : "";
    if (!jobId && rawHref) {
      // 若页面版本直接挂了职位详情数字链接（非 co*.html 公司主页），提取职位数字 ID
      const numericMatch = rawHref.match(/\/(\d{6,})\.html/);
      if (numericMatch) {
        jobId = numericMatch[1];
      }
    }
    if (!jobId) {
      // 兜底：使用公司链接编码 + 岗位名 + 薪资拼出稳定唯一标识，防止同公司多岗位碰撞
      const coMatch = rawHref.match(/\/(co[A-Za-z0-9]+)\.html/);
      const coKey = coMatch ? coMatch[1] : company.slice(0, 20);
      jobId = `card_${coKey}_${title}_${salary}`.replace(/\s+/g, "").slice(0, 80);
    }

    const areaEl = card.querySelector(".area, .d");
    const area = (
      sensorArea ||
      (areaEl ? (areaEl.innerText || "").replace(/\s+/g, " ").trim() : "")
    ).slice(0, 30);

    const applyBtn = card.querySelector(
      "button.btn.apply[trace-name='申请职位-职位下'], button.btn.apply, button[track-type='searchTrackButtonClick']"
    );
    const applyBtnText = applyBtn ? (applyBtn.innerText || "").replace(/\s+/g, " ").trim() : "";
    const alreadyApplied =
      /已申请|已投递/.test(applyBtnText) ||
      Boolean(
        applyBtn &&
          (applyBtn.disabled ||
            applyBtn.classList.contains("applied") ||
            applyBtn.classList.contains("is-disabled"))
      );

    return {
      card,
      jobId,
      title,
      salary,
      company,
      area,
      applyBtn,
      applyBtnText,
      alreadyApplied
    };
  }

  function getJob51Cards() {
    const direct = document.querySelectorAll(".joblist-item");
    if (direct.length > 0) return Array.from(direct);
    return Array.from(document.querySelectorAll(".j_joblist .e"));
  }

  function getJob51PageSignature() {
    const cards = getJob51Cards();
    if (cards.length === 0) return "";
    const first = extractJob51CardInfo(cards[0]);
    const last = extractJob51CardInfo(cards[cards.length - 1]);
    return `${cards.length}|${first.jobId}|${first.title}|${last.jobId}`;
  }

  const JOB51_PAGER_XPATH =
    '//*[@id="app"]/div/div[2]/div/div/div[2]/div[1]/div/div[2]/div/div[3]/div/div/div/ul';

  function getJob51PagerUl() {
    try {
      const xr = document.evaluate(
        JOB51_PAGER_XPATH,
        document,
        null,
        XPathResult.FIRST_ORDERED_NODE_TYPE,
        null
      );
      if (xr.singleNodeValue) return xr.singleNodeValue;
    } catch {
      // 忽略 XPath 异常，走 CSS 选择器兜底
    }
    return document.querySelector("ul.el-pager, .bottom-page ul");
  }

  function getJob51CurrentPage() {
    const pagerUl = getJob51PagerUl();
    const activeLi =
      (pagerUl && pagerUl.querySelector("li.number.active, li.active")) ||
      document.querySelector(".el-pager li.active");
    const num = activeLi ? parseInt((activeLi.innerText || "").trim(), 10) : 1;
    return Number.isFinite(num) ? num : 1;
  }

  /**
   * 51job 不需要下滑加载，直接点击底部分页栏 `ul > li.number` 动态切换页面
   * 优先点击页码等于 targetPageNum 的 <li class="number">N</li>，若被折叠在省略号后则点击 btn-next
   */
  async function switchJob51Page(targetPageNum, waitMs = 1800) {
    const targetText = String(targetPageNum);
    if (getJob51CurrentPage() === targetPageNum) {
      return true;
    }

    const prevSig = getJob51PageSignature();
    const pagerUl = getJob51PagerUl();
    let clicked = false;

    if (pagerUl) {
      const targetLi = Array.from(pagerUl.querySelectorAll("li.number")).find(
        (li) => (li.innerText || "").trim() === targetText
      );
      if (targetLi) {
        targetLi.scrollIntoView({ behavior: "instant", block: "center" });
        await sleep(100);
        targetLi.click();
        clicked = true;
      }
    }

    if (!clicked) {
      const nextBtn =
        document.querySelector("button.btn-next:not([disabled])") ||
        document.querySelector(".el-pagination button.btn-next:not([disabled])");
      if (nextBtn && !nextBtn.disabled) {
        nextBtn.scrollIntoView({ behavior: "instant", block: "center" });
        await sleep(100);
        nextBtn.click();
        clicked = true;
      }
    }

    if (!clicked) {
      const jumpInput = document.querySelector("#jump_page");
      const jumpBtn = document.querySelector("span.jumpPage");
      if (jumpInput && jumpBtn) {
        setElementText(jumpInput, targetText);
        jumpBtn.click();
        clicked = true;
      }
    }
    if (!clicked) return false;

    const deadline = Date.now() + Math.max(waitMs, 3000);
    await sleep(350);
    while (Date.now() < deadline) {
      const curSig = getJob51PageSignature();
      const curPage = getJob51CurrentPage();
      if ((curSig && curSig !== prevSig) || curPage === targetPageNum) {
        await sleep(250);
        return true;
      }
      await sleep(200);
    }
    return getJob51PageSignature() !== prevSig || getJob51CurrentPage() === targetPageNum;
  }

  function scanJob51JobsIntoMap(jobMap, pageIdx = 1) {
    const cards = getJob51Cards();
    const baseSearchUrl = location.href.split("#")[0];
    for (const card of cards) {
      const info = extractJob51CardInfo(card);
      if (!info.title || !info.jobId) continue;
      if (info.alreadyApplied) continue;

      const dedupKey = `job51:${info.jobId}`;
      if (jobMap.has(dedupKey)) continue;

      const storedUrl = `${baseSearchUrl}#job51_id=${encodeURIComponent(info.jobId)}&page=${pageIdx}`;
      jobMap.set(dedupKey, {
        url: storedUrl,
        title: info.title,
        company: info.company,
        salary: info.salary,
        area: info.area,
        job_id: info.jobId,
        page: pageIdx
      });
    }
  }

  async function handleCollectJob51Jobs(targetCount = 30, waitMs = 1800) {
    const jobMap = new Map();
    let stagnantPages = 0;
    const maxPages = Math.max(Math.ceil(targetCount / 20) + 4, 10);

    // 51job 不需要下滑加载：每页直接解析当前页全部卡片，再点击底部 <li class="number">N</li> 切页
    for (let pageIdx = 1; pageIdx <= maxPages && jobMap.size < targetCount; pageIdx++) {
      if (pageIdx > 1) {
        const switched = await switchJob51Page(pageIdx, waitMs);
        if (!switched) break;
      }

      const beforeCount = jobMap.size;
      scanJob51JobsIntoMap(jobMap, getJob51CurrentPage());

      if (jobMap.size >= targetCount) break;
      if (jobMap.size <= beforeCount && pageIdx > 1) {
        stagnantPages += 1;
        if (stagnantPages >= 2) break;
      } else {
        stagnantPages = 0;
      }
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      ext_version: "0.3.1",
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      current_page: getJob51CurrentPage(),
      reached_bottom: jobs.length < targetCount,
      jobs
    };
  }

  async function handleJob51Page(pageNum = 1, waitMs = 1800) {
    const switched = await switchJob51Page(pageNum, waitMs);
    const jobMap = new Map();
    scanJob51JobsIntoMap(jobMap, getJob51CurrentPage());
    const pagerUl = getJob51PagerUl();
    const pages = pagerUl
      ? Array.from(pagerUl.querySelectorAll("li.number")).map((li) => (li.innerText || "").trim())
      : [];
    return {
      ok: true,
      ext_version: "0.3.1",
      switched,
      requested_page: pageNum,
      current_page: getJob51CurrentPage(),
      available_pages: pages,
      count: jobMap.size,
      jobs: Array.from(jobMap.values())
    };
  }

  function detectJob51DailyLimit() {
    const kws = ["今日投递太多", "您今日投递太多", "休息一下明天再来", "达到上限", "次数过多"];
    const toasts = document.querySelectorAll(".el-message, .el-notification, .van-toast, .el-dialog__body");
    for (const el of toasts) {
      if (!isElementVisible(el)) continue;
      const t = (el.innerText || "").trim();
      if (kws.some((k) => t.includes(k))) return true;
    }
    const bodyText = document.body ? document.body.innerText || "" : "";
    return kws.some((k) => bodyText.includes(k));
  }

  function detectJob51VerifyOrLogin() {
    const title = document.title || "";
    if (/滑动验证|访问验证|安全验证/.test(title)) return true;
    const h1 = document.querySelector("h1");
    if (h1 && /访问验证|安全验证|滑动验证/.test((h1.innerText || "").trim())) return true;
    const dialogs = document.querySelectorAll(".el-dialog, .van-popup, [class*='login']");
    for (const d of dialogs) {
      if (!isElementVisible(d)) continue;
      const t = (d.innerText || "").trim();
      if (t.length < 400 && (/短信登录|密码登录|扫码登录|请先登录|滑动完成验证|请完成安全验证/.test(t))) {
        return true;
      }
    }
    return false;
  }

  function isJob51ExternalOrYjsText(text) {
    return /应届生|yingjiesheng|需要到企业招聘平台单独申请|外部招聘平台|跳转.*平台|前往.*平台|跳转至/.test(
      text || ""
    );
  }

  function hasVisibleJob51Modal() {
    const els = document.querySelectorAll(
      ".el-dialog__body, .el-message-box__message, .successContent, .van-popup"
    );
    for (const el of els) {
      if (isElementVisible(el) && (el.innerText || "").trim().length > 0) return true;
    }
    return false;
  }

  async function dismissJob51Modal(preferCancel = false) {
    const cancelRe = /取消|暂不|不了|关闭|我知道了|知道了/;
    const okRe = /确定|知道了|好的|关闭/;
    const footerBtns = Array.from(
      document.querySelectorAll(".el-dialog__footer button, .el-message-box__btns button, .el-dialog button")
    ).filter((b) => isElementVisible(b));

    if (preferCancel) {
      const cancelBtn = footerBtns.find((b) => cancelRe.test((b.innerText || "").trim()));
      if (cancelBtn) {
        cancelBtn.click();
        await sleep(180);
        return;
      }
    }

    const closeBtn = document.querySelector(
      "button.el-dialog__headerbtn, .van-popup__close-icon, button[aria-label='Close'], i.el-dialog__close"
    );
    if (preferCancel && closeBtn && isElementVisible(closeBtn)) {
      if (closeBtn.tagName === "I" && closeBtn.parentElement) {
        closeBtn.parentElement.click();
      } else {
        closeBtn.click();
      }
      await sleep(180);
      return;
    }

    const okBtn = footerBtns.find((b) => okRe.test((b.innerText || "").trim()));
    if (!preferCancel && okBtn) {
      okBtn.click();
      await sleep(180);
      return;
    }

    if (closeBtn && isElementVisible(closeBtn)) {
      if (closeBtn.tagName === "I" && closeBtn.parentElement) {
        closeBtn.parentElement.click();
      } else {
        closeBtn.click();
      }
      await sleep(180);
      return;
    }

    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await sleep(150);
  }

  async function closeJob51Dialogs() {
    let outcome = "";

    // 1. 优先检测“应届生 / 企业外部招聘平台跳转”提示：绝不点击确认跳转，直接取消/关闭并跳过该岗位
    const bodies = document.querySelectorAll(
      ".el-dialog__body, .el-dialog, .successContent, .el-message-box__message, .van-popup"
    );
    for (const b of bodies) {
      if (!isElementVisible(b)) continue;
      const t = (b.innerText || "").trim();
      if (t.length > 0 && t.length < 600 && isJob51ExternalOrYjsText(t)) {
        await dismissJob51Modal(true);
        return "external_only";
      }
    }

    // 2. 如有简历选择 / 确认投递弹窗，先点击确认按钮
    const confirmBtns = document.querySelectorAll(
      ".el-dialog__footer button, .el-message-box__btns button, .el-dialog button"
    );
    for (const b of confirmBtns) {
      if (!isElementVisible(b)) continue;
      const t = (b.innerText || "").replace(/\s+/g, " ").trim();
      if (t === "确认投递" || t === "立即投递" || t === "确认申请") {
        b.click();
        await sleep(500);
        break;
      }
    }

    // 3. 检测“投递成功 / 下载App”等结果弹窗并快速关闭
    let shouldClose = false;
    for (const b of bodies) {
      if (!isElementVisible(b)) continue;
      const t = (b.innerText || "").trim();
      if (t.length > 0 && t.length < 600 && isJob51ExternalOrYjsText(t)) {
        await dismissJob51Modal(true);
        return "external_only";
      }
      if (t.includes("投递成功") || t.includes("申请成功") || t.includes("快来扫码下载")) {
        if (!outcome) outcome = "applied";
        shouldClose = true;
      }
    }

    if (shouldClose) {
      await dismissJob51Modal(false);
    }

    return outcome;
  }

  function findJob51CardOnPage(targetJobId, targetTitle, targetCompany) {
    const cards = getJob51Cards();
    const parsed = cards.map(extractJob51CardInfo);

    if (targetJobId) {
      const exact = parsed.find((c) => c.jobId === targetJobId);
      if (exact) return exact;
    }

    const normTitle = (targetTitle || "").replace(/\s+/g, " ").trim();
    const normComp = (targetCompany || "").replace(/\s+/g, " ").trim();
    if (normTitle) {
      const bothMatch = parsed.find(
        (c) => c.title === normTitle && (!normComp || c.company === normComp)
      );
      if (bothMatch) return bothMatch;

      const titleMatch = parsed.find((c) => c.title === normTitle);
      if (titleMatch) return titleMatch;
    }
    return null;
  }

  /**
   * 前程无忧 51job 列表页单卡片直投：
   * 直接在 we.51job.com/pc/search 搜索结果页定位对应岗位卡片并点击其
   * `<button class="btn apply" trace-name="申请职位-职位下"> 投递 </button>`，
   * 规避打开 jobs.51job.com 详情页触发的滑动验证墙。
   */
  async function handleApplyJob51Card(req) {
    const targetJobId = String(req.job_id || "").trim();
    const targetTitle = String(req.title || "").trim();
    const targetCompany = String(req.company || "").trim();
    const targetPage = Math.max(Number(req.target_page) || 1, 1);

    if (detectJob51VerifyOrLogin()) {
      return { ok: true, status: "need_verify", message: "检测到 51job 验证/登录提示" };
    }

    // 等待列表卡片渲染完成（首次打开或刚跳转搜索页）
    const waitDeadline = Date.now() + 5000;
    while (Date.now() < waitDeadline && getJob51Cards().length === 0) {
      if (detectJob51VerifyOrLogin()) {
        return { ok: true, status: "need_verify", message: "检测到 51job 验证/登录提示" };
      }
      await sleep(300);
    }

    await closeJob51Dialogs();

    let found = findJob51CardOnPage(targetJobId, targetTitle, targetCompany);

    // 若当前页未找到，先尝试直接切换到目标页码 <li class="number">targetPage</li>
    if (!found && getJob51CurrentPage() !== targetPage) {
      await switchJob51Page(targetPage, 2000);
      found = findJob51CardOnPage(targetJobId, targetTitle, targetCompany);
    }

    // 若仍未找到（可能列表排序微调），从当前页向后逐页查找最多 3 页
    if (!found) {
      const startPage = getJob51CurrentPage();
      for (let offset = 1; offset <= 3 && !found; offset++) {
        const switched = await switchJob51Page(startPage + offset, 2000);
        if (!switched) break;
        found = findJob51CardOnPage(targetJobId, targetTitle, targetCompany);
      }
    }

    if (!found) {
      return {
        ok: true,
        status: "not_found",
        message: `未在当前搜索结果中找到岗位「${targetTitle || targetJobId}」`
      };
    }

    if (found.alreadyApplied) {
      return {
        ok: true,
        status: "already_applied",
        btn_text: found.applyBtnText
      };
    }

    if (!found.applyBtn) {
      return {
        ok: true,
        status: "not_found",
        message: `找到岗位卡片「${found.title}」，但未找到投递按钮`
      };
    }

    found.card.scrollIntoView({ behavior: "instant", block: "center" });
    await sleep(60);
    found.applyBtn.click();

    // 点击后按 120ms 间隔短轮询（最多 900ms），一旦出现按钮状态变化、弹窗或上限提示立即提前退出，避免无谓空等
    for (let i = 0; i < 8; i++) {
      await sleep(120);
      if (detectJob51DailyLimit()) {
        return { ok: true, status: "daily_limit", message: "检测到 51job 今日投递已达上限" };
      }
      if (detectJob51VerifyOrLogin()) {
        return { ok: true, status: "need_verify", message: "点击投递后弹出 51job 登录或验证" };
      }
      if (hasVisibleJob51Modal()) {
        break;
      }
      const curTxt = (found.applyBtn.innerText || "").replace(/\s+/g, " ").trim();
      if (/已申请|已投递/.test(curTxt)) {
        break;
      }
    }

    const dialogOutcome = await closeJob51Dialogs();
    if (detectJob51DailyLimit()) {
      return { ok: true, status: "daily_limit", message: "检测到 51job 今日投递已达上限" };
    }
    if (detectJob51VerifyOrLogin()) {
      return { ok: true, status: "need_verify", message: "需要完成 51job 登录或验证" };
    }

    const afterText = (found.applyBtn.innerText || "").replace(/\s+/g, " ").trim();
    if (dialogOutcome === "external_only") {
      return {
        ok: true,
        status: "external_only",
        btn_text: afterText,
        message: "检测到应届生/外部平台跳转提示，已立即跳过"
      };
    }
    return {
      ok: true,
      status: "applied",
      btn_text: afterText
    };
  }

  /**
   * 智联招聘新版分栏搜索页（www.zhaopin.com/jobs/）岗位采集与右侧面板直投：
   * - 左侧卡片：div.job-card（激活态 div.job-card.job-card--active）
   * - 公司名：a.job-card__company-name / .job-card__company-name（同时通过 background MAIN world 同步完整 Vue job 字段）
   * - 薪资：span.job-card__salary
   * - 自动下滑 window.scrollTo + dispatchEvent('scroll') 加载更多卡片
   * - 右侧直投按钮：button.job-detail-summary__apply（“立即投递”）
   */
  async function requestZhilianAnnotate() {
    try {
      await chrome.runtime.sendMessage({ internal: "annotate_zhilian" });
    } catch {
      // 忽略通信失败，继续走纯 DOM 解析兜底
    }
  }

  function extractZhilianCardInfo(card) {
    const ds = card.dataset || {};

    const titleClamp = card.querySelector(".vue-clamp__text, .job-card__title-main, .job-card__title-clamp");
    const domTitle = (
      (titleClamp && (titleClamp.getAttribute("aria-label") || titleClamp.textContent)) ||
      ""
    )
      .replace(/\s+/g, " ")
      .trim();
    const title = (ds.zlTitle || domTitle || "").replace(/\s+/g, " ").trim();

    const companyEl = card.querySelector(
      "a.job-card__company-name, .job-card__company-name, div.companyinfo__name, a.companyinfo__name"
    );
    const domCompany = (
      (companyEl && (companyEl.getAttribute("title") || companyEl.innerText)) ||
      ""
    )
      .replace(/\s+/g, " ")
      .trim();
    const company = (ds.zlCompany || domCompany || "").replace(/\s+/g, " ").trim();

    const salaryEl = card.querySelector(".job-card__salary, p.jobinfo__salary, [class*='salary']");
    const domSalary = salaryEl ? (salaryEl.innerText || "").replace(/\s+/g, " ").trim() : "";
    const salary = (ds.zlSalary || domSalary || "").replace(/\s+/g, " ").trim();

    const locEl = card.querySelector(".job-card__location span, .job-card__location, div.jobinfo__other-info-item");
    const domArea = (
      (locEl && (locEl.getAttribute("title") || locEl.innerText)) ||
      ""
    )
      .replace(/\s+/g, " ")
      .trim();
    const area = (ds.zlArea || domArea || "").replace(/\s+/g, " ").trim().slice(0, 40);

    let zlId = (ds.zlId || "").trim();
    if (!zlId) {
      const compHref = companyEl && companyEl.getAttribute ? companyEl.getAttribute("href") || "" : "";
      const czMatch = compHref.match(/companydetail\/([A-Za-z0-9]+)\.htm/);
      const czKey = czMatch ? czMatch[1] : company.slice(0, 16);
      zlId = `zlcard_${czKey}_${title}_${salary}`.replace(/\s+/g, "").slice(0, 80);
    }

    return { card, zlId, title, company, salary, area };
  }

  function scanZhilianJobsIntoMap(jobMap) {
    const newCards = document.querySelectorAll("div.job-card");
    if (newCards.length > 0) {
      const baseSearchUrl = location.href.split("#")[0];
      for (const card of newCards) {
        const info = extractZhilianCardInfo(card);
        if (!info.title && !info.company) continue;
        const finalTitle = info.title || "(未命名岗位)";
        const dedupKey = `zhilian:${info.zlId}`;
        if (jobMap.has(dedupKey)) continue;

        const storedUrl = `${baseSearchUrl}#zl_id=${encodeURIComponent(info.zlId)}`;
        jobMap.set(dedupKey, {
          url: storedUrl,
          job_id: info.zlId,
          title: finalTitle,
          company: info.company,
          salary: info.salary,
          area: info.area
        });
      }
      return;
    }

    // 兼容旧版智联列表页（div.joblist-box__item）
    const legacyCards = document.querySelectorAll("div.joblist-box__item");
    for (const card of legacyCards) {
      const linkEl = card.querySelector("a.jobinfo__name, a[href*='jobdetail/']");
      if (!linkEl) continue;
      const rawHref = linkEl.getAttribute("href");
      if (!rawHref || rawHref.startsWith("javascript:")) continue;
      let fullUrl;
      try {
        fullUrl = new URL(rawHref, location.origin).href;
      } catch {
        continue;
      }
      const dedupKey = fullUrl.split("?")[0];
      if (jobMap.has(dedupKey)) continue;

      const companyEl = card.querySelector(
        "div.companyinfo__name, a.companyinfo__name, .job-card__company-name"
      );
      const salaryEl = card.querySelector("p.jobinfo__salary, .job-card__salary, [class*='salary']");
      const areaEl = card.querySelector("div.jobinfo__other-info-item");

      jobMap.set(dedupKey, {
        url: fullUrl,
        title: (linkEl.innerText || "").replace(/\s+/g, " ").trim() || "(未命名岗位)",
        company: companyEl ? (companyEl.innerText || "").replace(/\s+/g, " ").trim() : "",
        salary: salaryEl ? (salaryEl.innerText || "").replace(/\s+/g, " ").trim() : "",
        area: areaEl ? (areaEl.innerText || "").replace(/\s+/g, " ").trim() : ""
      });
    }
  }

  async function handleCollectZhilianJobs(targetCount = 30, waitMs = 1500) {
    const jobMap = new Map();
    let stagnantRounds = 0;
    const maxRounds = Math.max(Math.ceil(targetCount / 15) + 6, 15);

    for (let round = 0; round < maxRounds && jobMap.size < targetCount; round++) {
      await requestZhilianAnnotate();
      const beforeCount = jobMap.size;
      const beforeDomCards = document.querySelectorAll("div.job-card").length;
      scanZhilianJobsIntoMap(jobMap);

      if (jobMap.size >= targetCount) break;

      // 自动下滑触发智联无限滚动加载下一批 20 条岗位
      const cardsNow = document.querySelectorAll("div.job-card");
      if (cardsNow.length > 0) {
        const lastCard = cardsNow[cardsNow.length - 1];
        lastCard.scrollIntoView({ behavior: "instant", block: "end" });
      }
      window.scrollTo(0, document.documentElement.scrollHeight);
      window.dispatchEvent(new Event("scroll"));

      // 轮询等待新卡片加载出来（最多等待 waitMs + 1000ms）
      const deadline = Date.now() + Math.max(waitMs, 1800);
      await sleep(350);
      while (Date.now() < deadline) {
        if (document.querySelectorAll("div.job-card").length > beforeDomCards) {
          await sleep(250);
          break;
        }
        await sleep(200);
      }

      await requestZhilianAnnotate();
      scanZhilianJobsIntoMap(jobMap);

      if (jobMap.size <= beforeCount) {
        stagnantRounds += 1;
        if (stagnantRounds >= 3) break;
      } else {
        stagnantRounds = 0;
      }
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      ext_version: "0.3.1",
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      reached_bottom: jobs.length < targetCount,
      jobs
    };
  }

  function detectZhilianVerifyOrLogin() {
    const title = document.title || "";
    if (/验证|安全检查|登录/.test(title)) return true;
    const modals = document.querySelectorAll(".zp-passport-widget, [class*='login-modal'], [class*='verify']");
    for (const m of modals) {
      if (!isElementVisible(m)) continue;
      const t = (m.innerText || "").trim();
      if (t.length > 0 && t.length < 400 && /验证码登录|密码登录|扫码登录|安全验证|滑动验证/.test(t)) {
        return true;
      }
    }
    return false;
  }

  function detectZhilianDailyLimit() {
    const bodyText = document.body ? document.body.innerText || "" : "";
    return /今日投递.*上限|投递次数已达上限|明天再来|达到.*投递上限/.test(bodyText);
  }

  async function findZhilianCardOnPage(targetId, targetTitle, targetCompany) {
    await requestZhilianAnnotate();
    const cards = Array.from(document.querySelectorAll("div.job-card")).map(extractZhilianCardInfo);

    if (targetId) {
      const exact = cards.find((c) => c.zlId === targetId);
      if (exact) return exact;
    }

    const normTitle = (targetTitle || "").replace(/\s+/g, " ").trim();
    const normComp = (targetCompany || "").replace(/\s+/g, " ").trim();
    if (normTitle) {
      const both = cards.find((c) => c.title === normTitle && (!normComp || c.company === normComp));
      if (both) return both;
      const titleOnly = cards.find((c) => c.title === normTitle);
      if (titleOnly) return titleOnly;
    }
    if (normComp) {
      const compOnly = cards.find((c) => c.company === normComp);
      if (compOnly) return compOnly;
    }
    return null;
  }

  /**
   * 智联招聘分栏搜索页直投（不跳转详情页）：
   * 1. 在左侧列表定位目标 div.job-card（如不在首屏则自动下滑加载）
   * 2. 点击卡片激活 div.job-card--active，等待右侧详情面板同步更新
   * 3. 直接点击右侧 `<button class="a-button job-detail-summary__apply a--bordered a--filled">立即投递</button>`
   * 4. 若弹出「留在此页 / 继续沟通」引导框，自动点击「留在此页」留在搜索页继续下一条
   */
  async function handleApplyZhilianCard(req) {
    const targetId = String(req.job_id || "").trim();
    const targetTitle = String(req.title || "").trim();
    const targetCompany = String(req.company || "").trim();

    if (detectZhilianVerifyOrLogin()) {
      return { ok: true, status: "need_verify", message: "检测到智联登录或安全验证" };
    }

    const waitDeadline = Date.now() + 5000;
    while (Date.now() < waitDeadline && document.querySelectorAll("div.job-card").length === 0) {
      if (detectZhilianVerifyOrLogin()) {
        return { ok: true, status: "need_verify", message: "检测到智联登录或安全验证" };
      }
      await sleep(250);
    }

    // 先关闭可能残留的「留在此页」引导弹窗
    const stayBtnInit = Array.from(
      document.querySelectorAll(".deliver-greeting-modal__footer button, .deliver-greeting-modal button, button")
    ).find((b) => isElementVisible(b) && (b.innerText || "").trim() === "留在此页");
    if (stayBtnInit) {
      stayBtnInit.click();
      await sleep(150);
    }

    let found = await findZhilianCardOnPage(targetId, targetTitle, targetCompany);

    // 若目标卡片在更下方，自动下滑加载最多 8 批
    for (let step = 0; step < 8 && !found; step++) {
      const beforeCount = document.querySelectorAll("div.job-card").length;
      window.scrollTo(0, document.documentElement.scrollHeight);
      window.dispatchEvent(new Event("scroll"));
      const dl = Date.now() + 1800;
      await sleep(300);
      while (Date.now() < dl && document.querySelectorAll("div.job-card").length <= beforeCount) {
        await sleep(200);
      }
      found = await findZhilianCardOnPage(targetId, targetTitle, targetCompany);
      if (document.querySelectorAll("div.job-card").length <= beforeCount) break;
    }

    if (!found) {
      return {
        ok: true,
        status: "not_found",
        message: `未在智联搜索列表中找到岗位「${targetTitle || targetId}」`
      };
    }

    // 点击左侧卡片激活（使其成为 job-card--active 并刷新右侧详情面板）
    found.card.scrollIntoView({ behavior: "instant", block: "center" });
    await sleep(60);
    found.card.click();

    // 等待右侧详情标题与投递按钮同步刷新（最多 2s，提前退出）
    const syncDeadline = Date.now() + 2000;
    await sleep(180);
    while (Date.now() < syncDeadline) {
      const detailTitle = document.querySelector(".job-detail-summary__title-text");
      const detailText = detailTitle ? (detailTitle.innerText || "").replace(/\s+/g, " ").trim() : "";
      const applyBtn = document.querySelector(
        "button.job-detail-summary__apply, button.a-button.job-detail-summary__apply"
      );
      if (
        applyBtn &&
        isElementVisible(applyBtn) &&
        (!found.title || !detailText || detailText.includes(found.title.slice(0, 6)))
      ) {
        break;
      }
      await sleep(120);
    }

    const applyBtn = document.querySelector(
      "button.job-detail-summary__apply, button.a-button.job-detail-summary__apply"
    );
    if (!applyBtn || !isElementVisible(applyBtn)) {
      return {
        ok: true,
        status: "not_found",
        message: `已点击卡片「${found.title}」，但未找到右侧「立即投递」按钮`
      };
    }

    const btnText = (applyBtn.innerText || "").replace(/\s+/g, " ").trim();
    if (
      /已投递|已申请|继续沟通|立即沟通/.test(btnText) ||
      applyBtn.disabled ||
      applyBtn.className.includes("disabled")
    ) {
      return { ok: true, status: "already_applied", btn_text: btnText };
    }

    applyBtn.click();

    // 短轮询结果（最多 1.2s，出现弹窗/状态变化/上限立即退出）
    for (let i = 0; i < 10; i++) {
      await sleep(120);
      if (detectZhilianDailyLimit()) {
        return { ok: true, status: "daily_limit", message: "检测到智联招聘今日投递已达上限" };
      }
      if (detectZhilianVerifyOrLogin()) {
        return { ok: true, status: "need_verify", message: "点击立即投递后弹出智联登录或验证" };
      }

      // 若出现“确认投递 / 确定”简历确认弹框则确认
      const confirmBtn = Array.from(document.querySelectorAll("button")).find(
        (b) =>
          isElementVisible(b) &&
          /^(确认投递|立即投递|确定)$/.test((b.innerText || "").trim()) &&
          b !== applyBtn
      );
      if (confirmBtn) {
        confirmBtn.click();
        await sleep(300);
      }

      // 若出现投递后的“留在此页 / 继续沟通”弹窗，点“留在此页”继续在当前分栏页投递
      const stayBtn = Array.from(
        document.querySelectorAll(".deliver-greeting-modal__footer button, .deliver-greeting-modal button, button")
      ).find((b) => isElementVisible(b) && (b.innerText || "").trim() === "留在此页");
      if (stayBtn) {
        stayBtn.click();
        await sleep(150);
        break;
      }

      const curTxt = (applyBtn.innerText || "").replace(/\s+/g, " ").trim();
      if (/已投递|已申请|继续沟通/.test(curTxt)) {
        break;
      }
    }

    const afterText = (applyBtn.innerText || "").replace(/\s+/g, " ").trim();
    return { ok: true, status: "applied", btn_text: afterText };
  }

  /**
   * 牛客网岗位卡片扫描与 Element UI 翻页采集（已通过原生 Chrome 实测确认选择器）
   */
  function scanNowcoderJobsIntoMap(jobMap) {
    const cards = document.querySelectorAll(".job-card-item");
    if (cards.length > 0) {
      for (const card of cards) {
        const linkEl = card.querySelector("a[href*='/jobs/detail/']");
        if (!linkEl) continue;
        const rawHref = linkEl.getAttribute("href");
        if (!rawHref) continue;
        let fullUrl;
        try {
          fullUrl = new URL(rawHref, location.origin).href;
        } catch {
          continue;
        }
        const dedupKey = fullUrl.split("?")[0];
        if (jobMap.has(dedupKey)) continue;

        const titleEl = card.querySelector(".job-name") || linkEl;
        const salaryEl = card.querySelector(".job-salary");
        const companyEl =
          card.querySelector(".company-name, [class*='company-name'], .line-two a, .line-two span");

        jobMap.set(dedupKey, {
          url: fullUrl,
          title: (titleEl.innerText || "").replace(/\s+/g, " ").trim() || "(未命名岗位)",
          company: companyEl ? (companyEl.innerText || "").replace(/\s+/g, " ").trim() : "",
          salary: salaryEl ? (salaryEl.innerText || "").replace(/\s+/g, " ").trim() : "",
          area: ""
        });
      }
      return;
    }

    const links = document.querySelectorAll("a[href*='/jobs/detail/']");
    for (const a of links) {
      const rawHref = a.getAttribute("href");
      if (!rawHref) continue;
      let fullUrl;
      try {
        fullUrl = new URL(rawHref, location.origin).href;
      } catch {
        continue;
      }
      const dedupKey = fullUrl.split("?")[0];
      if (jobMap.has(dedupKey)) continue;
      jobMap.set(dedupKey, {
        url: fullUrl,
        title: (a.innerText || "").replace(/\s+/g, " ").trim().slice(0, 40) || "(未命名岗位)",
        company: "",
        salary: "",
        area: ""
      });
    }
  }

  async function handleCollectNowcoderJobs(targetCount = 30, waitMs = 1800, keyword = "") {
    // 若搜索页输入框未自动带入关键词，自动填入并按回车触发前端搜索
    if (keyword) {
      const searchInput = document.querySelector("input[placeholder*='请输入公司名或职位名搜索']");
      if (searchInput && (searchInput.value || "").trim() !== keyword.trim()) {
        setElementText(searchInput, keyword.trim());
        searchInput.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, bubbles: true }));
        searchInput.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", code: "Enter", keyCode: 13, bubbles: true }));
        await sleep(1600);
      }
    }

    const jobMap = new Map();
    let stagnantPages = 0;
    const maxPages = Math.max(Math.ceil(targetCount / 20) + 4, 12);

    for (let pageIdx = 0; pageIdx < maxPages && jobMap.size < targetCount; pageIdx++) {
      const beforeCount = jobMap.size;
      window.scrollTo({ top: document.body.scrollHeight * 0.6, behavior: "smooth" });
      await sleep(500);
      scanNowcoderJobsIntoMap(jobMap);

      if (jobMap.size >= targetCount) break;
      if (jobMap.size <= beforeCount && pageIdx > 0) {
        stagnantPages += 1;
        if (stagnantPages >= 2) break;
      } else {
        stagnantPages = 0;
      }

      const nextBtn =
        document.querySelector(".el-pagination button.btn-next:not([disabled])") ||
        document.querySelector("button.btn-next:not([disabled]):not(.disabled)");
      if (!nextBtn || nextBtn.disabled) break;

      nextBtn.scrollIntoView({ behavior: "smooth", block: "center" });
      nextBtn.click();
      await sleep(waitMs);
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      ext_version: "0.2.6",
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      reached_bottom: jobs.length < targetCount,
      jobs
    };
  }

  /**
   * 猎聘岗位卡片扫描：提取详情页 URL、岗位名称、公司与薪资并按 URL 去重
   */
  function scanLiepinJobsIntoMap(jobMap) {
    // 关闭可能遮挡列表的订阅提示弹层
    const closeSub = document.querySelector("div[class*='subscribe-close-btn']");
    if (closeSub && isElementVisible(closeSub)) {
      closeSub.click();
    }

    const cards = document.querySelectorAll(
      "div[class*='jobCardPcContainer'], div[class*='job-card-pc-container']"
    );
    if (cards.length > 0) {
      for (const card of cards) {
        const linkEl = card.querySelector("a[href*='/job/'], a[href*='/lptjob/'], a[href*='/a/'], a[href]");
        if (!linkEl) continue;
        const rawHref = linkEl.getAttribute("href");
        if (!rawHref || rawHref.startsWith("javascript:")) continue;

        let fullUrl;
        try {
          fullUrl = new URL(rawHref, location.origin).href;
        } catch {
          continue;
        }
        const dedupKey = fullUrl.split("?")[0];
        if (jobMap.has(dedupKey)) continue;

        const titleEl = card.querySelector("[class*='job-title'], .ellipsis-1") || linkEl;
        const companyEl = card.querySelector("[class*='company-name'], span.company-name");
        const salaryEl = card.querySelector("[class*='job-salary'], span[class*='salary']");
        const areaEl = card.querySelector("[class*='job-dq'], span[class*='dq']");

        jobMap.set(dedupKey, {
          url: fullUrl,
          title: (titleEl.innerText || "").replace(/\s+/g, " ").trim() || "(未命名岗位)",
          company: companyEl ? companyEl.innerText.replace(/\s+/g, " ").trim() : "",
          salary: salaryEl ? salaryEl.innerText.replace(/\s+/g, " ").trim() : "",
          area: areaEl ? areaEl.innerText.replace(/\s+/g, " ").trim() : ""
        });
      }
      return;
    }

    // 兜底逻辑：扫描所有指向猎聘岗位详情的链接
    const links = document.querySelectorAll("a[href*='/job/'], a[href*='/lptjob/'], a[href*='/a/']");
    for (const a of links) {
      const rawHref = a.getAttribute("href");
      if (!rawHref) continue;
      let fullUrl;
      try {
        fullUrl = new URL(rawHref, location.origin).href;
      } catch {
        continue;
      }
      const dedupKey = fullUrl.split("?")[0];
      if (jobMap.has(dedupKey)) continue;
      jobMap.set(dedupKey, {
        url: fullUrl,
        title: (a.innerText || "").replace(/\s+/g, " ").trim() || "(未命名岗位)",
        company: "",
        salary: "",
        area: ""
      });
    }
  }

  /**
   * 猎聘采集逻辑：猎聘搜索页使用 Ant Design 分页（li.ant-pagination-next），
   * 每页采集完卡片后点击“下一页”继续采集，直至达到 targetCount 或到达末页。
   */
  async function handleCollectLiepinJobs(targetCount = 30, waitMs = 1800) {
    const jobMap = new Map();
    let stagnantPages = 0;
    const maxPages = Math.max(Math.ceil(targetCount / 15) + 5, 15);

    for (let pageIdx = 0; pageIdx < maxPages && jobMap.size < targetCount; pageIdx++) {
      const beforeCount = jobMap.size;
      window.scrollTo({ top: document.body.scrollHeight * 0.6, behavior: "smooth" });
      await sleep(500);
      scanLiepinJobsIntoMap(jobMap);

      if (jobMap.size >= targetCount) break;

      if (jobMap.size <= beforeCount && pageIdx > 0) {
        stagnantPages += 1;
        if (stagnantPages >= 2) break;
      } else {
        stagnantPages = 0;
      }

      // 查找可用的 AntD 下一页按钮
      const nextBtn =
        document.querySelector("li.ant-pagination-next:not(.ant-pagination-disabled) button.ant-pagination-item-link") ||
        document.querySelector("li.ant-pagination-next:not(.ant-pagination-disabled)");
      if (!nextBtn) break;

      nextBtn.scrollIntoView({ behavior: "smooth", block: "center" });
      nextBtn.click();
      await sleep(waitMs);
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      reached_bottom: jobs.length < targetCount,
      jobs
    };
  }

  /**
   * 辅助函数：在指定上下文节点下执行 XPath，返回匹配节点数组
   */
  function evalXPathAll(xpath, context = document) {
    const res = document.evaluate(xpath, context, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
    const out = [];
    for (let i = 0; i < res.snapshotLength; i++) {
      out.push(res.snapshotItem(i));
    }
    return out;
  }

  function evalXPathFirst(xpath, context = document) {
    return document.evaluate(xpath, context, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null).singleNodeValue;
  }

  /**
   * 实时解析实习僧动态 WOFF 字体（/interns/iconfonts/file?rand=...），
   * 读取其中的 post v2.0 字形名（uniXXXX）与 cmap Format 4 映射表，
   * 将私有区乱码 100% 还原为真实标题与薪资明文（零外部依赖，使用浏览器原生 DecompressionStream）。
   */
  let cachedSxsFontUrl = "";
  let cachedSxsFontMap = {};

  async function loadShixisengFontMap() {
    const htmlStr = document.documentElement?.innerHTML || "";
    const m = htmlStr.match(/\/interns\/iconfonts\/file\?rand=[0-9.]+/);
    if (!m) return {};
    const fontUrl = m[0];
    if (fontUrl === cachedSxsFontUrl && Object.keys(cachedSxsFontMap).length > 0) {
      return cachedSxsFontMap;
    }

    try {
      const buf = await (await fetch(fontUrl)).arrayBuffer();
      const dv = new DataView(buf);
      // 校验 WOFF 1.0 魔数 "wOFF" (0x774F4646)
      if (dv.getUint32(0) !== 0x774f4646) return {};

      const numTables = dv.getUint16(12);
      const tables = {};
      for (let i = 0; i < numTables; i++) {
        const base = 44 + i * 20;
        const tag = String.fromCharCode(
          dv.getUint8(base),
          dv.getUint8(base + 1),
          dv.getUint8(base + 2),
          dv.getUint8(base + 3)
        );
        const off = dv.getUint32(base + 4);
        const compLen = dv.getUint32(base + 8);
        const origLen = dv.getUint32(base + 12);
        if (tag !== "post" && tag !== "cmap") continue;

        const slice = new Uint8Array(buf, off, compLen);
        if (compLen < origLen) {
          const ds = new DecompressionStream("deflate");
          const writer = ds.writable.getWriter();
          writer.write(slice);
          writer.close();
          const inflated = await new Response(ds.readable).arrayBuffer();
          tables[tag] = new DataView(inflated);
        } else {
          tables[tag] = new DataView(buf, off, origLen);
        }
      }

      if (!tables.post || !tables.cmap) return {};

      // 1. 解析 post v2.0 表：glyphId -> 真实字符
      const post = tables.post;
      const numGlyphs = post.getUint16(32);
      const indices = [];
      for (let i = 0; i < numGlyphs; i++) {
        indices.push(post.getUint16(34 + i * 2));
      }
      let p = 34 + numGlyphs * 2;
      const pascal = [];
      while (p < post.byteLength) {
        const sl = post.getUint8(p++);
        let s = "";
        for (let j = 0; j < sl && p < post.byteLength; j++) {
          s += String.fromCharCode(post.getUint8(p++));
        }
        pascal.push(s);
      }
      const gidToChar = {};
      for (let g = 0; g < numGlyphs; g++) {
        const idx = indices[g];
        if (idx >= 258 && idx - 258 < pascal.length) {
          const nm = pascal[idx - 258];
          if (nm.startsWith("uni")) {
            const cp = parseInt(nm.slice(3), 16);
            if (!Number.isNaN(cp)) gidToChar[g] = String.fromCodePoint(cp);
          } else if (nm.length === 1) {
            gidToChar[g] = nm;
          }
        }
      }

      // 2. 解析 cmap Format 4 子表：私有区码点 -> glyphId -> 真实字符
      const cmap = tables.cmap;
      const numSub = cmap.getUint16(2);
      let sub = -1;
      for (let i = 0; i < numSub; i++) {
        const off = cmap.getUint32(8 + i * 8);
        if (cmap.getUint16(off) === 4) {
          sub = off;
          break;
        }
      }

      const map = {};
      if (sub >= 0) {
        const seg = cmap.getUint16(sub + 6) / 2;
        const startBase = sub + 16 + seg * 2;
        const deltaBase = startBase + seg * 2;
        const roBase = deltaBase + seg * 2;
        for (let s = 0; s < seg; s++) {
          const ec = cmap.getUint16(sub + 14 + s * 2);
          const sc = cmap.getUint16(startBase + s * 2);
          const delta = cmap.getInt16(deltaBase + s * 2);
          const ro = cmap.getUint16(roBase + s * 2);
          if (sc === 0xffff) break;
          for (let cp = sc; cp <= ec; cp++) {
            let gid =
              ro === 0
                ? (cp + delta) & 0xffff
                : cmap.getUint16(roBase + s * 2 + ro + (cp - sc) * 2);
            if (ro !== 0 && gid !== 0) gid = (gid + delta) & 0xffff;
            if (gidToChar[gid]) {
              map[String.fromCodePoint(cp)] = gidToChar[gid];
            }
          }
        }
      }

      cachedSxsFontUrl = fontUrl;
      cachedSxsFontMap = map;
      return map;
    } catch {
      return {};
    }
  }

  function decodeShixisengText(raw, fontMap) {
    if (!raw) return "";
    let out = "";
    for (const ch of raw) {
      if (fontMap && fontMap[ch]) {
        out += fontMap[ch];
      } else {
        const code = ch.codePointAt(0);
        if (code < 0xe000 || code > 0xf8ff) {
          out += ch;
        }
      }
    }
    return out.replace(/\s+/g, " ").trim();
  }

  /**
   * 实习僧单页岗位扫描（基于 XPath + 实时 WOFF 解码）：
   * 优先匹配 div[@searchtype='intern'] 与 intern-wrap 卡片，还原标题与薪资明文。
   */
  function scanShixisengJobsIntoMap(jobMap, fontMap) {
    const cards = evalXPathAll("//div[@searchtype='intern' or contains(@class, 'intern-wrap')]");
    if (cards.length > 0) {
      for (const card of cards) {
        const linkEl =
          evalXPathFirst(".//div[contains(@class, 'intern-detail__job')]//a[contains(@class, 'title') and contains(@href, '/intern/')]", card) ||
          evalXPathFirst(".//a[contains(@class, 'title') and contains(@href, '/intern/')]", card) ||
          evalXPathFirst(".//a[contains(@href, '/intern/')]", card);
        if (!linkEl) continue;
        const rawHref = linkEl.getAttribute("href");
        if (!rawHref || rawHref.startsWith("javascript:")) continue;

        let fullUrl;
        try {
          fullUrl = new URL(rawHref, location.origin).href;
        } catch {
          continue;
        }
        const dedupKey = fullUrl.split("?")[0];
        if (jobMap.has(dedupKey)) continue;

        const companyEl =
          evalXPathFirst(".//div[contains(@class, 'intern-detail__company')]//a[contains(@class, 'title')]", card) ||
          evalXPathFirst(".//*[contains(@class, 'company')]", card);
        const salaryEl = evalXPathFirst(".//span[contains(@class, 'day')]", card);
        const areaEl = evalXPathFirst(".//span[contains(@class, 'city')]", card);

        const decodedSalary = salaryEl ? decodeShixisengText(salaryEl.innerText || "", fontMap) : "";
        const cleanSalary = /\d/.test(decodedSalary) ? decodedSalary : "薪资见详情";

        jobMap.set(dedupKey, {
          url: fullUrl,
          title: decodeShixisengText(linkEl.innerText || "", fontMap) || "(未命名岗位)",
          company: companyEl ? (companyEl.innerText || "").replace(/\s+/g, " ").trim() : "",
          salary: cleanSalary,
          area: areaEl ? (areaEl.innerText || "").replace(/\s+/g, " ").trim() : ""
        });
      }
      return;
    }

    // 兜底逻辑：XPath 直接提取所有 /intern/ 链接
    const links = evalXPathAll("//a[contains(@href, '/intern/')]");
    for (const a of links) {
      const rawHref = a.getAttribute("href");
      if (!rawHref) continue;
      let fullUrl;
      try {
        fullUrl = new URL(rawHref, location.origin).href;
      } catch {
        continue;
      }
      const dedupKey = fullUrl.split("?")[0];
      if (jobMap.has(dedupKey)) continue;
      jobMap.set(dedupKey, {
        url: fullUrl,
        title: decodeShixisengText(a.innerText || "", fontMap) || "(未命名岗位)",
        company: "",
        salary: "薪资见详情",
        area: ""
      });
    }
  }

  /**
   * 实习僧采集：加载当前页 WOFF 映射表后扫描本页岗位（single_page=true 时由 Rust 通过 page=1,2,3... 换页）
   */
  async function handleCollectShixisengJobs(targetCount = 30, waitMs = 1200, singlePage = true) {
    const jobMap = new Map();
    await sleep(500);
    const fontMap = await loadShixisengFontMap();
    scanShixisengJobsIntoMap(jobMap, fontMap);

    if (!singlePage && jobMap.size < targetCount) {
      let stagnantPages = 0;
      const maxPages = Math.max(Math.ceil(targetCount / 15) + 5, 15);
      for (let pageIdx = 1; pageIdx < maxPages && jobMap.size < targetCount; pageIdx++) {
        const beforeCount = jobMap.size;
        const nextBtn =
          document.querySelector(".el-pagination button.btn-next:not([disabled])") ||
          document.querySelector("button.btn-next:not([disabled]):not(.disabled)");
        if (!nextBtn || nextBtn.disabled) break;
        nextBtn.click();
        await sleep(waitMs);
        const nextFontMap = await loadShixisengFontMap();
        scanShixisengJobsIntoMap(jobMap, nextFontMap);
        if (jobMap.size <= beforeCount) {
          stagnantPages += 1;
          if (stagnantPages >= 2) break;
        } else {
          stagnantPages = 0;
        }
      }
    }

    const jobs = Array.from(jobMap.values()).slice(0, targetCount);
    return {
      ok: true,
      ext_version: "0.2.3",
      font_decoded: Object.keys(fontMap).length,
      title: document.title,
      url: location.href,
      target: targetCount,
      count: jobs.length,
      reached_bottom: jobs.length === 0,
      jobs
    };
  }

  /**
   * 动作 2：click（按 @eN 编号点击元素）
   */
  function handleClick(ref) {
    const el = refMap.get(ref);
    if (!el) {
      return { ok: false, error: `找不到编号 ${ref}，请先执行 observe 重新扫描页面。` };
    }
    if (!el.isConnected) {
      return { ok: false, error: `元素 ${ref} 已从页面消失（可能页面刷新了），请重新 observe。` };
    }

    el.scrollIntoView({ behavior: "smooth", block: "center" });
    el.focus();
    el.click();

    return {
      ok: true,
      message: `已点击 ${ref} (${getElementLabel(el) || el.tagName.toLowerCase()})`
    };
  }

  /**
   * 动作 3：type（按 @eN 编号输入文字，兼容 React / Vue 受控输入框和 contenteditable）
   */
  function setElementText(el, text) {
    el.scrollIntoView({ behavior: "smooth", block: "center" });
    el.focus();

    if (el.isContentEditable) {
      el.textContent = text;
    } else if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
      const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const nativeSetter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
      if (nativeSetter) {
        nativeSetter.call(el, text);
      } else {
        el.value = text;
      }
    } else {
      return false;
    }

    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  }

  function handleType(ref, text = "") {
    const el = refMap.get(ref);
    if (!el) {
      return { ok: false, error: `找不到编号 ${ref}，请先执行 observe 重新扫描页面。` };
    }
    if (!setElementText(el, text)) {
      return { ok: false, error: `${ref} (${el.tagName}) 不是输入框，无法输入文字。` };
    }
    return { ok: true, message: `已在 ${ref} 输入内容（长度 ${text.length}）` };
  }

  /**
   * 动作 4：read（读取页面可见正文）
   */
  function handleRead(maxChars = 1500) {
    const text = (document.body?.innerText || "").replace(/\n{3,}/g, "\n\n").trim();
    return {
      ok: true,
      title: document.title,
      url: location.href,
      text: text.slice(0, maxChars),
      truncated: text.length > maxChars
    };
  }

  /**
   * 动作 5：scroll（滚动页面）
   */
  function handleScroll(direction = "down", pixels = 600) {
    const delta = direction === "up" ? -Math.abs(pixels) : Math.abs(pixels);
    window.scrollBy({ top: delta, behavior: "smooth" });
    return { ok: true, message: `已向${direction === "up" ? "上" : "下"}滚动 ${Math.abs(delta)} 像素` };
  }

  /**
   * 动作 6：upload_image（通过 DataTransfer 给隐藏的 <input type="file"> 写入本地图片并触发上传）
   * 参考 Get_jobs 项目 Boss.java 中的定位器，不要求控件可见，只要已挂载在 DOM 中即可。
   */
  function findImageFileInput() {
    const selectors = [
      "div.btn-sendimg[aria-label='发送图片'] input[type='file']",
      "div[aria-label='发送图片'].btn-sendimg input[type='file']",
      "[aria-label='发送图片'] input[type='file']",
      "input[type='file'][accept*='image/gif'][accept*='image/jpeg']",
      "input[type='file'][accept*='image']",
      "input[type='file']"
    ];

    // 先在主文档查找，再检查同源 iframe
    const docs = [document];
    document.querySelectorAll("iframe").forEach((frame) => {
      try {
        if (frame.contentDocument) docs.push(frame.contentDocument);
      } catch {
        // 跨域 iframe 无权访问，直接忽略
      }
    });

    for (const doc of docs) {
      for (const sel of selectors) {
        const el = doc.querySelector(sel);
        if (el) return el;
      }
    }
    return null;
  }

  function handleUploadImage(base64Data, filename = "resume.png", mimeType = "image/png") {
    const inputEl = findImageFileInput();
    if (!inputEl) {
      return {
        ok: false,
        not_found: true,
        error: "当前页面未找到图片上传控件（<input type='file'>），可能处于不含发图按钮的简化打招呼层。"
      };
    }

    // 把 Python 传来的 Base64 字符串解码成二进制字节数组
    const binaryStr = atob(base64Data);
    const bytes = new Uint8Array(binaryStr.length);
    for (let i = 0; i < binaryStr.length; i++) {
      bytes[i] = binaryStr.charCodeAt(i);
    }

    // 用 DataTransfer 构造标准 FileList 并赋值给 input.files，再派发 change 事件触发网页上传逻辑
    const file = new File([bytes], filename, { type: mimeType });
    const dt = new DataTransfer();
    dt.items.add(file);
    inputEl.files = dt.files;
    inputEl.dispatchEvent(new Event("input", { bubbles: true }));
    inputEl.dispatchEvent(new Event("change", { bubbles: true }));

    return { ok: true, message: `已将图片 ${filename} 写入上传控件并触发发送` };
  }

  /**
   * 动作 7：按 CSS 选择器（及可选文本过滤）检查、点击或输入元素
   * 当传入 textContains 时，优先返回文字最精确/最紧致的内层匹配节点，避免误点包含该文字的外层父容器 div。
   */
  function findBySelector(selector, textContains = "", requireVisible = true) {
    const nodes = document.querySelectorAll(selector);
    let best = null;
    for (const el of nodes) {
      if (requireVisible && !isElementVisible(el)) continue;
      const text = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim();
      if (!textContains) {
        return { el, text };
      }
      if (!text.includes(textContains)) continue;
      if (text === textContains) {
        // 精确相等时优先取最内层（后出现的子元素通常比外层 div 更精确）
        best = { el, text };
      } else if (!best || text.length < best.text.length) {
        best = { el, text };
      }
    }
    return best;
  }

  function handleQuerySelector(req) {
    const found = findBySelector(req.selector, req.text_contains || "", req.require_visible !== false);
    if (!found) {
      return { ok: true, found: false, url: location.href, title: document.title };
    }

    if (req.action === "click") {
      found.el.scrollIntoView({ behavior: "smooth", block: "center" });
      found.el.focus();
      found.el.click();
    } else if (req.action === "type") {
      setElementText(found.el, req.text || "");
    }

    return {
      ok: true,
      found: true,
      text: found.text.slice(0, 80),
      url: location.href,
      title: document.title
    };
  }

  /**
   * 动作 8：在页面顶部显示/移除醒目的验证提醒横幅
   * 当流程检测到预期元素缺失（判定为风控验证）时调用，验证通过后自动移除
   */
  function handleBanner(show = true, message = "检测到风控验证或页面异常，请手动完成验证，完成后脚本会自动继续。") {
    const BANNER_ID = "__mini_agent_alert_banner__";
    const existing = document.getElementById(BANNER_ID);
    if (!show) {
      if (existing) existing.remove();
      return { ok: true };
    }
    if (existing) {
      existing.textContent = message;
      return { ok: true };
    }
    const bar = document.createElement("div");
    bar.id = BANNER_ID;
    bar.textContent = message;
    Object.assign(bar.style, {
      position: "fixed",
      top: "0",
      left: "0",
      width: "100%",
      padding: "12px 16px",
      background: "#dc2626",
      color: "#ffffff",
      fontSize: "15px",
      fontWeight: "700",
      textAlign: "center",
      zIndex: "2147483647",
      boxShadow: "0 2px 10px rgba(0,0,0,0.35)"
    });
    document.documentElement.appendChild(bar);
    return { ok: true };
  }

  /**
   * 跨平台登录拦截 / 风控验证检测：
   * - kind: "login" 表示需要重新登录（登录页跳转、猎聘 .ant-modal / 51job / 智联 / 牛客 / 实习僧登录弹窗、顶栏未登录按钮）
   * - kind: "risk"  表示出现滑块/图形验证码/安全检查
   * 用于区分“页面正常但岗位已下线/无投递按钮（记录失败，满 3 次自动删除）”与“需要人工登录/验证（置顶提醒并等待恢复）”。
   */
  function handleCheckRiskChallenge(checkHeaderLogin = false) {
    const href = location.href || "";
    const title = document.title || "";

    // 1. 明确的登录页 URL 跳转
    if (
      /\/login|\/signin|\/passport|c\.liepin\.com\/login|passport\.zhaopin\.com|login\.51job\.com|nowcoder\.com\/login/i.test(
        href
      )
    ) {
      return {
        ok: true,
        is_challenge: true,
        kind: "login",
        reason: `页面已跳转至登录页: ${href.slice(0, 80)}`
      };
    }

    // 2. 明确的风控验证页 URL 跳转
    if (/\/verify|\/captcha|\/slider|sec\.zhipin\.com|verify-slider/i.test(href)) {
      return {
        ok: true,
        is_challenge: true,
        kind: "risk",
        reason: `页面已跳转至验证地址: ${href.slice(0, 80)}`
      };
    }

    // 3. 页面标题检测
    if (/滑动验证|访问验证|安全验证|人机验证|行为验证|安全检查|验证页面/.test(title)) {
      return { ok: true, is_challenge: true, kind: "risk", reason: `页面标题显示验证提示: ${title}` };
    }
    if (/请先登录|用户登录|账号登录|登录-/.test(title)) {
      return { ok: true, is_challenge: true, kind: "login", reason: `页面标题显示需要登录: ${title}` };
    }

    const h1 = document.querySelector("h1");
    if (h1 && isElementVisible(h1)) {
      const h1t = (h1.innerText || "").trim();
      if (/访问验证|安全验证|滑动验证|人机验证|安全检查/.test(h1t)) {
        return { ok: true, is_challenge: true, kind: "risk", reason: `页面主标题提示: ${h1t}` };
      }
    }

    // 4. 检测常见验证码/滑块组件
    const riskWidgets = [
      ".geetest_panel",
      ".geetest_popup_box",
      ".nc_wrapper",
      ".nc-container",
      "#nc_1_n1z",
      ".tcaptcha-transform",
      ".verify-slider",
      ".captcha-verify-container",
      "iframe[src*='captcha']",
      "iframe[src*='verify']",
      "iframe[src*='tcaptcha']"
    ];
    for (const sel of riskWidgets) {
      const el = document.querySelector(sel);
      if (el && isElementVisible(el)) {
        return { ok: true, is_challenge: true, kind: "risk", reason: `检测到风控验证组件 (${sel})` };
      }
    }

    // 5. 检测各平台登录弹窗组件（覆盖 Ant Design .ant-modal 猎聘、Element UI .el-dialog、Vant、智联 passport、自定义登录框）
    const loginWidgets = [
      ".zp-passport-widget",
      ".ant-modal-content",
      ".ant-modal",
      ".el-dialog",
      ".van-popup",
      "[role='dialog']",
      "[class*='login-modal']",
      "[class*='login-dialog']",
      "[class*='login-box']",
      "[class*='login-pop']",
      "[class*='passport-modal']",
      "[class*='verify']",
      "[class*='captcha']"
    ];
    const loginTextRe =
      /短信登录|密码登录|扫码登录|验证码登录|手机号登录|微信扫码|立即登录|请先登录|登录后|重新登录|登录\/注册|注册\/登录|获取验证码|手机验证码/;
    const riskTextRe = /滑动完成验证|拖动滑块|点击完成验证|请完成安全验证|安全验证|人机验证|访问验证/;

    for (const sel of loginWidgets) {
      const nodes = document.querySelectorAll(sel);
      for (const m of nodes) {
        if (!isElementVisible(m)) continue;
        const t = (m.innerText || "").replace(/\s+/g, " ").trim();
        if (t.length === 0 || t.length > 600) continue;
        if (riskTextRe.test(t)) {
          return { ok: true, is_challenge: true, kind: "risk", reason: `检测到验证弹窗: ${t.slice(0, 60)}` };
        }
        if (loginTextRe.test(t)) {
          return { ok: true, is_challenge: true, kind: "login", reason: `检测到登录弹窗: ${t.slice(0, 60)}` };
        }
      }
    }

    // 6. 顶栏未登录态检测（按需开启，避免误判已登录页面）
    if (checkHeaderLogin) {
      const headerEls = document.querySelectorAll(
        "header a, header button, [class*='header'] a, [class*='header'] button, [class*='topbar'] a, #header-quick-menu-login, a[href*='login']"
      );
      for (const el of headerEls) {
        if (!isElementVisible(el)) continue;
        const rect = el.getBoundingClientRect();
        // 仅检查页面顶部导航区（y < 140px）的显式登录/注册入口
        if (rect.top < 0 || rect.top > 140) continue;
        const t = (el.innerText || "").replace(/\s+/g, "").trim();
        if (/^(登录|登录\/注册|注册\/登录|立即登录|请登录|求职者登录)$/.test(t)) {
          return {
            ok: true,
            is_challenge: true,
            kind: "login",
            reason: `页面顶栏显示未登录入口「${t}」`
          };
        }
      }
    }

    return { ok: true, is_challenge: false, kind: "", reason: "" };
  }

  // 注册消息监听器：支持同步指令与异步指令（collect_jobs）
  chrome.runtime.onMessage.addListener((req, _sender, sendResponse) => {
    // 异步指令：智联招聘分栏搜索页单卡片直投（左侧点卡片 + 右侧点立即投递）
    if (req.cmd === "apply_zhilian_card") {
      handleApplyZhilianCard(req)
        .then((res) => sendResponse(res))
        .catch((err) => sendResponse({ ok: false, error: `智联投递失败: ${err?.message || err}` }));
      return true;
    }

    // 异步指令：51job 切换页码并解析当前页（供终端调试脚本直接测试）
    if (req.cmd === "job51_page") {
      handleJob51Page(req.page || 1, req.wait_ms || 1800)
        .then((res) => sendResponse(res))
        .catch((err) => sendResponse({ ok: false, error: `51job 切页失败: ${err?.message || err}` }));
      return true;
    }

    // 异步指令：51job 列表页单卡片直投
    if (req.cmd === "apply_job51_card") {
      handleApplyJob51Card(req)
        .then((res) => sendResponse(res))
        .catch((err) => sendResponse({ ok: false, error: `51job 投递失败: ${err?.message || err}` }));
      return true;
    }

    // 异步采集命令：根据平台自动分派采集器
    if (req.cmd === "collect_jobs") {
      const isShixiseng = req.platform === "shixiseng" || location.hostname.includes("shixiseng.com");
      const isLiepin = req.platform === "liepin" || location.hostname.includes("liepin.com");
      const isJob51 = req.platform === "job51" || location.hostname.includes("51job.com");
      const isZhilian = req.platform === "zhilian" || location.hostname.includes("zhaopin.com");
      const isNowcoder = req.platform === "nowcoder" || location.hostname.includes("nowcoder.com");
      const task = isShixiseng
        ? handleCollectShixisengJobs(req.target || 30, req.wait_ms || 1200, req.single_page !== false)
        : isLiepin
          ? handleCollectLiepinJobs(req.target || 30, req.wait_ms || 1800)
          : isJob51
            ? handleCollectJob51Jobs(req.target || 30, req.wait_ms || 1800)
            : isZhilian
              ? handleCollectZhilianJobs(req.target || 30, req.wait_ms || 1800)
              : isNowcoder
                ? handleCollectNowcoderJobs(req.target || 30, req.wait_ms || 1800, req.keyword || "")
                : handleCollectJobs(req.target || 50, req.scroll_pixels || 900, req.wait_ms || 1200);
      task
        .then((res) => sendResponse(res))
        .catch((err) => sendResponse({ ok: false, error: `岗位采集失败: ${err?.message || err}` }));
      return true;
    }

    try {
      if (req.cmd === "observe") {
        sendResponse(handleObserve(req.limit ?? 200));
      } else if (req.cmd === "snapshot") {
        sendResponse(handleSnapshot(req.limit ?? 200));
      } else if (req.cmd === "click") {
        sendResponse(handleClick(req.ref));
      } else if (req.cmd === "type") {
        sendResponse(handleType(req.ref, req.text || ""));
      } else if (req.cmd === "read") {
        sendResponse(handleRead(req.max_chars || 1500));
      } else if (req.cmd === "scroll") {
        sendResponse(handleScroll(req.direction || "down", req.pixels || 600));
      } else if (req.cmd === "upload_image") {
        sendResponse(handleUploadImage(req.base64 || "", req.filename || "resume.png", req.mime_type || "image/png"));
      } else if (req.cmd === "query_selector") {
        sendResponse(handleQuerySelector(req));
      } else if (req.cmd === "banner") {
        sendResponse(handleBanner(req.show !== false, req.message));
      } else if (req.cmd === "check_risk_challenge") {
        sendResponse(handleCheckRiskChallenge(Boolean(req.check_header_login)));
      } else {
        sendResponse({ ok: false, error: `未知指令: ${req.cmd}` });
      }
    } catch (err) {
      sendResponse({ ok: false, error: `页面执行出错: ${err?.message || err}` });
    }
    return true;
  });
})();
