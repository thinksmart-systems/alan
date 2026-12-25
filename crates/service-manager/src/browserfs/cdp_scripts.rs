//! In-page JavaScript helpers executed over CDP `Runtime.evaluate` by [`super::cdp::CdpBrowserBackend`].
//!
//! Security invariants:
//! - Masks password, OTP/MFA, and credit-card input values *inside* the page before they cross
//!   CDP into `browserfs`, and omits sensitive `contenteditable` subtrees from `page_text_excerpt`.
//! - Resolves anchor `href`, `<form action>`, and submitter `formaction` destinations against the
//!   document's effective base URL (`document.baseURI` / `<base href>`).
//! - Uses native prototype `value` setters on `<input>`, `<textarea>`, and `<select>` before
//!   dispatching `InputEvent` / `Event` so React-controlled inputs update cleanly.

use alan_ap::ErrorCode;
use serde_json::{Value, json};

use super::types::BrowserBackendError;

/// DOM/accessibility snapshot extractor executed inside the target page.
pub(super) const SNAPSHOT_EXTRACTOR_JS: &str = r#"(() => {
  const MAX_EL = 256;
  const MAX_TEXT = 8192;
  const getStrAttr = (node, attr) => {
    const v = node && node.getAttribute ? node.getAttribute(attr) : null;
    return typeof v === 'string' ? v : null;
  };
  const isHidden = (node, checkVisibility) => {
    if (!node || (node.nodeType !== undefined && node.nodeType !== 1)) return false;
    if (node.hidden) return true;
    const tag = (node.tagName || '').toLowerCase();
    if (tag === 'dialog' && !node.open && getStrAttr(node, 'open') === null) return true;
    if (tag === 'input' && (getStrAttr(node, 'type') || '').toLowerCase() === 'hidden') return true;
    if (getStrAttr(node, 'aria-hidden') === 'true' || getStrAttr(node, 'hidden') !== null) return true;
    const checkVis = checkVisibility !== false;
    if (node.style) {
      if (node.style.display === 'none' || node.style.contentVisibility === 'hidden') return true;
      if (checkVis && (node.style.visibility === 'hidden' || node.style.visibility === 'collapse')) return true;
    }
    if (typeof window.getComputedStyle === 'function') {
      try {
        const st = window.getComputedStyle(node);
        if (st) {
          if (st.display === 'none' || st.contentVisibility === 'hidden') return true;
          if (checkVis && (st.visibility === 'hidden' || st.visibility === 'collapse')) return true;
        }
      } catch (_) {}
    }
    return false;
  };
  const hasComputedStyle = typeof window.getComputedStyle === 'function';
  const isHiddenTree = (node) => {
    let cur = node;
    let prev = null;
    while (cur && (cur.nodeType === undefined || cur.nodeType === 1)) {
      const checkVis = (cur === node) || !hasComputedStyle;
      if (isHidden(cur, checkVis)) return true;
      if (prev && (cur.tagName || '').toLowerCase() === 'details' && !cur.open && getStrAttr(cur, 'open') === null) {
        if ((prev.tagName || '').toLowerCase() !== 'summary') return true;
      }
      prev = cur;
      cur = cur.parentElement || cur.parentNode || null;
    }
    return false;
  };
  const selector = 'a,button,input,textarea,select,[role="button"],[role="link"],[role="textbox"],[role="checkbox"],[role="menuitem"],[role="combobox"],[contenteditable]:not([contenteditable="false"]),form';
  const nodes = Array.from(document.querySelectorAll(selector))
    .filter(el => !isHiddenTree(el))
    .slice(0, MAX_EL);
  if (typeof window.__alanNextRef !== 'number' || !Number.isFinite(window.__alanNextRef) || window.__alanNextRef < 1) {
    window.__alanNextRef = 1;
  }
  const selectedSet = new Set(nodes);
  const refRe = /^e([1-9][0-9]*)$/;
  const refCounts = new Map();
  const trackRef = (el, countIt) => {
    const existing = getStrAttr(el, 'data-alan-ref');
    const match = existing ? refRe.exec(existing) : null;
    if (match) {
      if (countIt) {
        refCounts.set(existing, (refCounts.get(existing) || 0) + 1);
      }
      const n = Number(match[1]);
      if (n >= window.__alanNextRef) window.__alanNextRef = n + 1;
    }
  };
  const allWithRef = document.querySelectorAll ? Array.from(document.querySelectorAll('[data-alan-ref]')) : [];
  for (const el of allWithRef) {
    trackRef(el, false);
    if (!selectedSet.has(el)) {
      try { if (el.removeAttribute) el.removeAttribute('data-alan-ref'); } catch (_) {}
    }
  }
  const remainingWithRef = document.querySelectorAll ? Array.from(document.querySelectorAll('[data-alan-ref]')) : [];
  const countedEls = new Set();
  for (const el of remainingWithRef) {
    countedEls.add(el);
    trackRef(el, true);
  }
  for (const el of nodes) {
    if (!countedEls.has(el)) {
      trackRef(el, true);
    }
  }
  const pageUrl = (window.location && window.location.href) || '';
  const baseEl = document.querySelector ? document.querySelector('base[href]') : null;
  let baseUri = (typeof document.baseURI === 'string' && document.baseURI) ? document.baseURI : pageUrl;
  if (!(typeof document.baseURI === 'string' && document.baseURI) && baseEl) {
    const rawBase = (getStrAttr(baseEl, 'href') || '').trim();
    if (rawBase) {
      try { baseUri = pageUrl ? new URL(rawBase, pageUrl).href : new URL(rawBase).href; } catch (_) {}
    }
  }
  const resolveEffectiveUrl = (rawAttr, domProp) => {
    if (typeof rawAttr === 'string') {
      const trimmed = rawAttr.trim();
      try {
        return baseUri ? new URL(trimmed, baseUri).href : (trimmed ? new URL(trimmed).href : null);
      } catch (_) {
        return typeof domProp === 'string' && domProp.trim() ? domProp.trim() : (trimmed || null);
      }
    }
    return typeof domProp === 'string' && domProp.trim() ? domProp.trim() : null;
  };
  const secretLabelRe = /password|passcode|one-time|verification code|authenticator|2fa|mfa|two-factor|\botp\b|passkey|credit card|card number|\bcvv\b|\bcvc\b|expiry|expiration date/;
  const isEditableContent = (el) => {
    const ceAttr = getStrAttr(el, 'contenteditable');
    return Boolean(el.isContentEditable || (ceAttr !== null && ceAttr.toLowerCase() !== 'false'));
  };
  const skipTags = new Set(['script', 'style', 'noscript', 'template', 'input', 'textarea', 'select', 'option']);
  const sensitiveNodes = new Set();
  const sensitiveTexts = new Set();
  const extractSafeSubtreeText = (root, maxLen, sep, skipAllEditable) => {
    if (!root) return '';
    if (!skipAllEditable && sensitiveNodes.size === 0) {
      return (root.innerText || root.textContent || '').trim().slice(0, maxLen);
    }
    if (root.childNodes && root.childNodes.length > 0) {
      const chunks = [];
      let totalLen = 0;
      const walk = (node) => {
        if (!node || totalLen >= maxLen) return;
        if (sensitiveNodes.has(node)) {
          chunks.push('[REDACTED]');
          totalLen += 10;
          return;
        }
        if (node.nodeType === 3) {
          const txt = (node.nodeValue || '').replace(/\s+/g, ' ').trim();
          if (txt) {
            chunks.push(txt);
            totalLen += txt.length + 1;
          }
          return;
        }
        if (node.nodeType !== 1) return;
        if (skipAllEditable && node !== root && isEditableContent(node)) return;
        const t = (node.tagName || '').toLowerCase();
        if (skipTags.has(t) || isHidden(node)) return;
        const kids = node.childNodes || [];
        for (let i = 0; i < kids.length && totalLen < maxLen; i++) {
          walk(kids[i]);
        }
      };
      walk(root);
      return chunks.join(sep).trim().slice(0, maxLen);
    }
    let rawText = (root.innerText || (skipAllEditable ? root.textContent : '') || '');
    const ordered = Array.from(sensitiveTexts).sort((a, b) => b.length - a.length);
    for (const secret of ordered) {
      if (secret) rawText = rawText.split(secret).join('[REDACTED]');
    }
    return rawText.trim().slice(0, maxLen);
  };
  const computeLabel = (el, editableContent) => {
    const labelledBy = getStrAttr(el, 'aria-labelledby');
    const labelledByText = labelledBy
      ? labelledBy.split(/\s+/).map(id => {
          const refEl = id && document.getElementById ? document.getElementById(id) : null;
          return (refEl && refEl !== el) ? extractSafeSubtreeText(refEl, 200, ' ', true) : '';
        }).filter(Boolean).join(' ')
      : '';
    const firstLabelText = (el.labels && el.labels[0] && el.labels[0] !== el)
      ? extractSafeSubtreeText(el.labels[0], 200, ' ', true)
      : '';
    const fallbackText = editableContent ? '' : extractSafeSubtreeText(el, 200, ' ', false);
    return (
      getStrAttr(el, 'aria-label') ||
      labelledByText ||
      getStrAttr(el, 'placeholder') ||
      getStrAttr(el, 'data-placeholder') ||
      firstLabelText ||
      fallbackText ||
      getStrAttr(el, 'name') ||
      getStrAttr(el, 'title') ||
      ''
    ).trim().slice(0, 200);
  };
  const looksLikeCardNumber = (raw) => {
    const digits = raw.replace(/[^0-9]/g, '');
    return digits.length >= 13 && digits.length <= 19 && /^[0-9 -]+$/.test(raw);
  };
  const isSensitiveControl = (el, inputType, autoLower, labelText) => {
    const secretHint = (labelText + ' ' + (getStrAttr(el, 'name') || '') + ' ' + (el.id || '')).toLowerCase();
    return inputType === 'password'
      || autoLower === 'current-password'
      || autoLower === 'new-password'
      || autoLower === 'one-time-code'
      || autoLower.startsWith('cc-')
      || secretLabelRe.test(secretHint);
  };
  const recordSensitiveEditable = (el, raw) => {
    sensitiveNodes.add(el);
    if (typeof raw === 'string' && raw.trim().length > 0) {
      sensitiveTexts.add(raw);
      sensitiveTexts.add(raw.trim());
    }
    if (typeof el.innerText === 'string' && el.innerText.trim().length > 0) {
      sensitiveTexts.add(el.innerText);
      sensitiveTexts.add(el.innerText.trim());
    }
  };
  // Pass 1: discover ALL sensitive contenteditable controls before computing any container
  // labels (e.g. an unlabeled `<form>` wrapping a sensitive textbox) or page text excerpts.
  const editableCandidates = new Set();
  for (const el of nodes) {
    if (isEditableContent(el)) editableCandidates.add(el);
  }
  if (document.querySelectorAll) {
    for (const ce of Array.from(document.querySelectorAll('[contenteditable]:not([contenteditable="false"]),[role="textbox"]'))) {
      if (isEditableContent(ce)) editableCandidates.add(ce);
    }
  }
  for (const ce of editableCandidates) {
    const autoLower = (getStrAttr(ce, 'autocomplete') || '').toLowerCase();
    const labelText = computeLabel(ce, true);
    const raw = typeof ce.textContent === 'string' ? ce.textContent : (typeof ce.innerText === 'string' ? ce.innerText : '');
    if (isSensitiveControl(ce, null, autoLower, labelText) || (raw.length > 0 && looksLikeCardNumber(raw))) {
      recordSensitiveEditable(ce, raw);
    }
  }
  const containsSensitiveNode = (el) => {
    if (sensitiveNodes.has(el)) return true;
    if (typeof el.contains === 'function') {
      for (const s of sensitiveNodes) {
        if (el.contains(s)) return true;
      }
    }
    return false;
  };
  const elements = [];
  for (const el of nodes) {
    const existing = getStrAttr(el, 'data-alan-ref');
    let ref;
    if (existing && refCounts.get(existing) === 1) {
      ref = existing;
    } else {
      ref = 'e' + (window.__alanNextRef++);
      try { el.setAttribute('data-alan-ref', ref); } catch (_) {}
    }
    const tag = (el.tagName || '').toLowerCase();
    const formAttrId = getStrAttr(el, 'form');
    const ownerForm = tag === 'form'
      ? el
      : (el.form
          || (formAttrId && document.getElementById ? document.getElementById(formAttrId) : null)
          || (el.closest ? el.closest('form') : null));
    let inputType = null;
    if (tag === 'input') {
      inputType = (getStrAttr(el, 'type') || 'text').toLowerCase();
    } else if (tag === 'button') {
      const rawBtnType = (getStrAttr(el, 'type') || '').toLowerCase();
      if (rawBtnType === 'submit' || (ownerForm && rawBtnType !== 'button' && rawBtnType !== 'reset')) {
        inputType = 'submit';
      } else {
        inputType = rawBtnType || 'button';
      }
    }
    const autocomplete = getStrAttr(el, 'autocomplete');
    const autoLower = (autocomplete || '').toLowerCase();
    const isContentEditable = isEditableContent(el);
    const role = getStrAttr(el, 'role') || (
      tag === 'a' ? 'link' :
      tag === 'button' || inputType === 'submit' || inputType === 'button' || inputType === 'image' ? 'button' :
      tag === 'select' ? 'combobox' :
      tag === 'textarea' || tag === 'input' || isContentEditable ? 'textbox' :
      tag
    );
    const labelText = computeLabel(el, isContentEditable);
    const isSecret = isSensitiveControl(el, inputType, autoLower, labelText)
      || (isContentEditable && containsSensitiveNode(el));
    let value = null;
    if (tag === 'input' || tag === 'textarea' || tag === 'select' || isContentEditable) {
      const raw = (tag === 'input' || tag === 'textarea' || tag === 'select')
        ? (typeof el.value === 'string' ? el.value : '')
        : (typeof el.textContent === 'string' ? el.textContent : (typeof el.innerText === 'string' ? el.innerText : ''));
      const isCard = raw.length > 0 && looksLikeCardNumber(raw);
      if (raw.length > 0) {
        value = (isSecret || isCard) ? '[REDACTED]' : raw.slice(0, 256);
      }
    }
    const anchor = tag === 'a' ? el : (el.closest ? el.closest('a[href]') : null);
    const isSubmitter = tag === 'button' || (tag === 'input' && (inputType === 'submit' || inputType === 'image'));
    const rawFormAction = isSubmitter ? getStrAttr(el, 'formaction') : null;
    const rawOwnerAction = getStrAttr(ownerForm, 'action');
    const formAction = rawFormAction !== null
      ? resolveEffectiveUrl(rawFormAction, typeof el.formAction === 'string' ? el.formAction : null)
      : (rawOwnerAction !== null
          ? resolveEffectiveUrl(rawOwnerAction, typeof ownerForm.action === 'string' ? ownerForm.action : null)
          : null);
    const rawAnchorHref = getStrAttr(anchor, 'href');
    const navHref = anchor
      ? resolveEffectiveUrl(rawAnchorHref, typeof anchor.href === 'string' ? anchor.href : null)
      : formAction;
    elements.push({
      ref_id: ref,
      role,
      name: labelText,
      value,
      href: navHref,
      input_type: inputType,
      autocomplete,
      in_form: Boolean(ownerForm),
      disabled: Boolean(el.disabled || getStrAttr(el, 'aria-disabled') === 'true')
    });
  }
  return {
    url: pageUrl,
    title: document.title || '',
    elements,
    page_text_excerpt: extractSafeSubtreeText(document.body, MAX_TEXT, '\n', false)
  };
})()"#;

pub(super) fn build_type_element_js(ref_json: &str, text_json: &str) -> String {
    format!(
        "(() => {{ \
const el = document.querySelector('[data-alan-ref=\"' + {ref_json} + '\"]'); \
if (!el) return {{ok:false,error:'ref not found'}}; \
const tag = (el.tagName || '').toLowerCase(); \
if (el.disabled || (el.getAttribute && el.getAttribute('aria-disabled') === 'true')) return {{ok:false,error:'element is disabled'}}; \
const text = {text_json}; \
const view = (el.ownerDocument && el.ownerDocument.defaultView) || (typeof window !== 'undefined' ? window : globalThis); \
const InputEvt = (view && typeof view.InputEvent === 'function') ? view.InputEvent : (typeof InputEvent === 'function' ? InputEvent : null); \
const Evt = (view && typeof view.Event === 'function') ? view.Event : Event; \
const makeInputEvt = () => InputEvt ? new InputEvt('input', {{bubbles:true,inputType:text.length === 0 ? 'deleteContentBackward' : 'insertText',data:text.length === 0 ? null : text}}) : new Evt('input', {{bubbles:true}}); \
if (tag === 'input' || tag === 'textarea') {{ \
  if (el.readOnly) return {{ok:false,error:'element is read-only'}}; \
  const inputType = tag === 'input' ? (((el.getAttribute && el.getAttribute('type')) || el.type || 'text') + '').toLowerCase() : ''; \
  if (tag === 'input' && ['button','checkbox','file','hidden','image','radio','reset','submit'].includes(inputType)) return {{ok:false,error:'element is not an editable text target'}}; \
  el.focus(); \
  const ctor = tag === 'textarea' ? (view && view.HTMLTextAreaElement) : (view && view.HTMLInputElement); \
  const desc = ctor && ctor.prototype && Object.getOwnPropertyDescriptor(ctor.prototype, 'value'); \
  if (desc && typeof desc.set === 'function') {{ desc.set.call(el, text); }} else {{ el.value = text; }} \
  el.dispatchEvent(makeInputEvt()); \
  el.dispatchEvent(new Evt('change', {{bubbles:true}})); \
  return {{ok:true}}; \
}} \
const ceAttr = el.getAttribute ? el.getAttribute('contenteditable') : null; \
if (el.isContentEditable || (typeof ceAttr === 'string' && ceAttr.toLowerCase() !== 'false')) {{ \
  el.focus(); \
  el.textContent = text; \
  el.dispatchEvent(makeInputEvt()); \
  return {{ok:true}}; \
}} \
return {{ok:false,error:'element is not an editable text target'}}; \
}})()"
    )
}

pub(super) fn build_select_element_js(ref_json: &str, val_json: &str) -> String {
    format!(
        "(() => {{ \
const el = document.querySelector('[data-alan-ref=\"' + {ref_json} + '\"]'); \
if (!el) return {{ok:false,error:'ref not found'}}; \
if ((el.tagName || '').toLowerCase() !== 'select') return {{ok:false,error:'element is not a select target'}}; \
if (el.disabled || (el.getAttribute && el.getAttribute('aria-disabled') === 'true')) return {{ok:false,error:'element is disabled'}}; \
const targetVal = {val_json}; \
if (!Array.from(el.options || []).some(o => o.value === targetVal)) return {{ok:false,error:'select option not found'}}; \
const view = (el.ownerDocument && el.ownerDocument.defaultView) || (typeof window !== 'undefined' ? window : globalThis); \
const Evt = (view && typeof view.Event === 'function') ? view.Event : Event; \
const desc = view && view.HTMLSelectElement && view.HTMLSelectElement.prototype && Object.getOwnPropertyDescriptor(view.HTMLSelectElement.prototype, 'value'); \
if (desc && typeof desc.set === 'function') {{ desc.set.call(el, targetVal); }} else {{ el.value = targetVal; }} \
el.dispatchEvent(new Evt('input', {{bubbles:true}})); \
el.dispatchEvent(new Evt('change', {{bubbles:true}})); \
return {{ok:true}}; \
}})()"
    )
}

/// Resolved Chrome DevTools Protocol `Input.dispatchKeyEvent` parameters for a `press` action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CdpKeyDescriptor {
    pub(super) key: String,
    pub(super) code: String,
    pub(super) windows_virtual_key_code: u32,
    pub(super) text: Option<String>,
    pub(super) unmodified_text: Option<String>,
    pub(super) modifiers: u32,
}

impl CdpKeyDescriptor {
    /// Resolve a W3C key name or single printable character into native CDP key parameters.
    pub(super) fn resolve(raw: &str) -> Result<Self, BrowserBackendError> {
        let mut chars = raw.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if ch == ' ' {
                return Ok(Self::text_key(" ", "Space", 32, " ", " ", 0));
            }
            if !ch.is_control() {
                return Ok(Self::from_printable_char(ch));
            }
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_UNSUPPORTED_KEY",
                "control characters are not supported in press actions",
            ));
        }

        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "enter" | "return" => Ok(Self::text_key("Enter", "Enter", 13, "\r", "\r", 0)),
            "space" | "spacebar" => Ok(Self::text_key(" ", "Space", 32, " ", " ", 0)),
            "tab" => Ok(Self::non_text_key("Tab", "Tab", 9)),
            "escape" | "esc" => Ok(Self::non_text_key("Escape", "Escape", 27)),
            "backspace" => Ok(Self::non_text_key("Backspace", "Backspace", 8)),
            "delete" | "del" => Ok(Self::non_text_key("Delete", "Delete", 46)),
            "insert" => Ok(Self::non_text_key("Insert", "Insert", 45)),
            "arrowleft" | "left" => Ok(Self::non_text_key("ArrowLeft", "ArrowLeft", 37)),
            "arrowup" | "up" => Ok(Self::non_text_key("ArrowUp", "ArrowUp", 38)),
            "arrowright" | "right" => Ok(Self::non_text_key("ArrowRight", "ArrowRight", 39)),
            "arrowdown" | "down" => Ok(Self::non_text_key("ArrowDown", "ArrowDown", 40)),
            "home" => Ok(Self::non_text_key("Home", "Home", 36)),
            "end" => Ok(Self::non_text_key("End", "End", 35)),
            "pageup" => Ok(Self::non_text_key("PageUp", "PageUp", 33)),
            "pagedown" => Ok(Self::non_text_key("PageDown", "PageDown", 34)),
            _ if lower.starts_with('f') => {
                if let Ok(num) = lower[1..].parse::<u32>()
                    && (1..=12).contains(&num)
                {
                    let name = format!("F{num}");
                    return Ok(Self::non_text_key(&name, &name, 111 + num));
                }
                Err(BrowserBackendError::new(
                    ErrorCode::BadRequest,
                    "BROWSER_UNSUPPORTED_KEY",
                    format!("unsupported press key `{trimmed}`"),
                ))
            }
            _ => Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "BROWSER_UNSUPPORTED_KEY",
                format!("unsupported press key `{trimmed}`"),
            )),
        }
    }

    /// Build the ordered CDP `Input.dispatchKeyEvent` payloads (down + up).
    pub(super) fn to_cdp_events(&self) -> [Value; 2] {
        let down = if let Some(text) = self.text.as_deref() {
            json!({
                "type": "keyDown",
                "key": self.key,
                "code": self.code,
                "windowsVirtualKeyCode": self.windows_virtual_key_code,
                "nativeVirtualKeyCode": self.windows_virtual_key_code,
                "text": text,
                "unmodifiedText": self.unmodified_text.as_deref().unwrap_or(text),
                "modifiers": self.modifiers,
            })
        } else {
            json!({
                "type": "rawKeyDown",
                "key": self.key,
                "code": self.code,
                "windowsVirtualKeyCode": self.windows_virtual_key_code,
                "nativeVirtualKeyCode": self.windows_virtual_key_code,
                "modifiers": self.modifiers,
            })
        };
        let up = json!({
            "type": "keyUp",
            "key": self.key,
            "code": self.code,
            "windowsVirtualKeyCode": self.windows_virtual_key_code,
            "nativeVirtualKeyCode": self.windows_virtual_key_code,
            "modifiers": self.modifiers,
        });
        [down, up]
    }

    fn non_text_key(key: &str, code: &str, vk: u32) -> Self {
        Self {
            key: key.to_string(),
            code: code.to_string(),
            windows_virtual_key_code: vk,
            text: None,
            unmodified_text: None,
            modifiers: 0,
        }
    }

    fn text_key(
        key: &str,
        code: &str,
        vk: u32,
        text: &str,
        unmodified_text: &str,
        modifiers: u32,
    ) -> Self {
        Self {
            key: key.to_string(),
            code: code.to_string(),
            windows_virtual_key_code: vk,
            text: Some(text.to_string()),
            unmodified_text: Some(unmodified_text.to_string()),
            modifiers,
        }
    }

    fn from_printable_char(ch: char) -> Self {
        const SHIFT_MOD: u32 = 8;
        let s = ch.to_string();
        if ch.is_ascii_lowercase() {
            let upper = ch.to_ascii_uppercase();
            return Self::text_key(&s, &format!("Key{upper}"), upper as u32, &s, &s, 0);
        }
        if ch.is_ascii_uppercase() {
            let lower = ch.to_ascii_lowercase().to_string();
            return Self::text_key(&s, &format!("Key{ch}"), ch as u32, &s, &lower, SHIFT_MOD);
        }
        if ch.is_ascii_digit() {
            return Self::text_key(&s, &format!("Digit{ch}"), ch as u32, &s, &s, 0);
        }
        let mapped: Option<(&str, u32, &str, u32)> = match ch {
            '!' => Some(("Digit1", 49, "1", SHIFT_MOD)),
            '@' => Some(("Digit2", 50, "2", SHIFT_MOD)),
            '#' => Some(("Digit3", 51, "3", SHIFT_MOD)),
            '$' => Some(("Digit4", 52, "4", SHIFT_MOD)),
            '%' => Some(("Digit5", 53, "5", SHIFT_MOD)),
            '^' => Some(("Digit6", 54, "6", SHIFT_MOD)),
            '&' => Some(("Digit7", 55, "7", SHIFT_MOD)),
            '*' => Some(("Digit8", 56, "8", SHIFT_MOD)),
            '(' => Some(("Digit9", 57, "9", SHIFT_MOD)),
            ')' => Some(("Digit0", 48, "0", SHIFT_MOD)),
            '-' => Some(("Minus", 189, "-", 0)),
            '_' => Some(("Minus", 189, "-", SHIFT_MOD)),
            '=' => Some(("Equal", 187, "=", 0)),
            '+' => Some(("Equal", 187, "=", SHIFT_MOD)),
            '[' => Some(("BracketLeft", 219, "[", 0)),
            '{' => Some(("BracketLeft", 219, "[", SHIFT_MOD)),
            ']' => Some(("BracketRight", 221, "]", 0)),
            '}' => Some(("BracketRight", 221, "]", SHIFT_MOD)),
            '\\' => Some(("Backslash", 220, "\\", 0)),
            '|' => Some(("Backslash", 220, "\\", SHIFT_MOD)),
            ';' => Some(("Semicolon", 186, ";", 0)),
            ':' => Some(("Semicolon", 186, ";", SHIFT_MOD)),
            '\'' => Some(("Quote", 222, "'", 0)),
            '"' => Some(("Quote", 222, "'", SHIFT_MOD)),
            ',' => Some(("Comma", 188, ",", 0)),
            '<' => Some(("Comma", 188, ",", SHIFT_MOD)),
            '.' => Some(("Period", 190, ".", 0)),
            '>' => Some(("Period", 190, ".", SHIFT_MOD)),
            '/' => Some(("Slash", 191, "/", 0)),
            '?' => Some(("Slash", 191, "/", SHIFT_MOD)),
            '`' => Some(("Backquote", 192, "`", 0)),
            '~' => Some(("Backquote", 192, "`", SHIFT_MOD)),
            _ => None,
        };
        if let Some((code, vk, unmod, mods)) = mapped {
            Self::text_key(&s, code, vk, &s, unmod, mods)
        } else {
            Self::text_key(&s, "", 0, &s, &s, 0)
        }
    }
}
