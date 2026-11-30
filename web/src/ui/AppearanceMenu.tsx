import { Contrast, Cpu, Monitor, Moon, RotateCcw, Settings, Sun, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useAppearance } from '../appearance.js';
import type { ThemePreference } from '../theme.js';
import { useLanguage, type Language } from './language.js';

export interface AppearanceMenuProps {
  isDark?: boolean;
  defaultOpen?: boolean;
  language?: Language;
  onLanguageChange?: (language: Language) => void;
  theme?: ThemePreference;
  onThemeChange?: (theme: ThemePreference) => void;
  hardware?: boolean;
  onHardwareToggle?: () => void;
  checkOnStartup?: boolean;
  onCheckOnStartupToggle?: () => void;
  startupSettingError?: string | null;
}

export function AppearanceMenu({
  isDark,
  defaultOpen = false,
  language,
  onLanguageChange,
  theme,
  onThemeChange,
  hardware,
  onHardwareToggle,
  checkOnStartup,
  onCheckOnStartupToggle,
  startupSettingError,
}: AppearanceMenuProps) {
  const { language: ctxLanguage, setLanguage: ctxSetLanguage } = useLanguage();
  const { appearance, updateAppearance, resetAppearance } = useAppearance();
  const [open, setOpen] = useState(defaultOpen);
  const [fallbackTheme, setFallbackTheme] = useState<ThemePreference>(isDark ? 'dark' : 'light');
  const [fallbackHardware, setFallbackHardware] = useState(true);
  const [fallbackCheckOnStartup, setFallbackCheckOnStartup] = useState(true);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

  const activeLanguage = language ?? ctxLanguage;
  const handleLanguageChange = onLanguageChange ?? ctxSetLanguage;
  const activeTheme = theme ?? fallbackTheme;
  const handleThemeChange = onThemeChange ?? setFallbackTheme;
  const activeHardware = hardware ?? fallbackHardware;
  const handleHardwareToggle = onHardwareToggle ?? (() => setFallbackHardware((prev) => !prev));
  const activeCheckOnStartup = checkOnStartup ?? fallbackCheckOnStartup;
  const handleCheckOnStartupToggle =
    onCheckOnStartupToggle ?? (() => setFallbackCheckOnStartup((prev) => !prev));

  const t = (en: string, vi: string) => (activeLanguage === 'vi' ? vi : en);
  const nextTheme: ThemePreference =
    activeTheme === 'light' ? 'dark' : activeTheme === 'dark' ? 'system' : 'light';

  const isDarkDom =
    typeof document !== 'undefined' && document.documentElement?.dataset?.theme === 'dark';
  const darkActive = isDark !== undefined ? isDark : activeTheme === 'dark' || isDarkDom;

  const closeModal = useCallback((restoreFocus = false) => {
    setOpen(false);
    if (restoreFocus) {
      triggerRef.current?.focus();
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeModal(true);
      }
    };
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (
        popoverRef.current &&
        !popoverRef.current.contains(target) &&
        triggerRef.current &&
        !triggerRef.current.contains(target)
      ) {
        closeModal(false);
      }
    };

    document.addEventListener('keydown', onKeyDown, true);
    document.addEventListener('pointerdown', onPointerDown);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('pointerdown', onPointerDown);
    };
  }, [open, closeModal]);

  const modal = open ? (
    <div
      className="settings-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          closeModal(false);
        }
      }}
    >
      <div
        ref={popoverRef}
        role="dialog"
        aria-modal="true"
        aria-label={t('Appearance settings', 'Tuỳ chỉnh diện mạo')}
        className="popover appearance-popover settings-modal"
      >
        <div className="settings-modal-head">
          <h2 className="settings-modal-title">{t('Settings', 'Cài đặt')}</h2>
          <button
            type="button"
            className="btn ghost settings-close"
            aria-label={t('Close settings', 'Đóng cài đặt')}
            onClick={() => closeModal(true)}
          >
            <X size={18} strokeWidth={2.25} aria-hidden="true" />
          </button>
        </div>

        <div className="settings-row-grid">
          <div className="appearance-section">
            <div className="appearance-section-title">{t('Language', 'Ngôn ngữ')}</div>
            <div className="toggle appearance-seg" role="group" aria-label={t('Language', 'Ngôn ngữ')}>
              <button
                type="button"
                aria-pressed={activeLanguage === 'en'}
                onClick={() => handleLanguageChange('en')}
              >
                EN
              </button>
              <button
                type="button"
                aria-pressed={activeLanguage === 'vi'}
                onClick={() => handleLanguageChange('vi')}
              >
                VI
              </button>
            </div>
          </div>

          <div className="appearance-section">
            <div className="appearance-section-title">{t('Hardware', 'Phần cứng')}</div>
            <button
              type="button"
              id="resToggle"
              className="tbtn"
              aria-pressed={activeHardware}
              aria-label={t('Hardware', 'Phần cứng')}
              onClick={handleHardwareToggle}
            >
              <Cpu size={15} aria-hidden="true" />
              <span>{t('Hardware', 'Phần cứng')}</span>
            </button>
          </div>
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Theme', 'Giao diện')}</div>
          <div className="settings-theme-row">
            <button
              type="button"
              className="tbtn settings-theme-cycle"
              aria-label={t('Theme', 'Giao diện')}
              title={t('Switch light / dark / system', 'Đổi sáng / tối / hệ thống')}
              onClick={() => handleThemeChange(nextTheme)}
            >
              <Contrast size={15} aria-hidden="true" />
              <span>
                {activeTheme === 'light'
                  ? t('Light', 'Sáng')
                  : activeTheme === 'dark'
                    ? t('Dark', 'Tối')
                    : t('System', 'Hệ thống')}
              </span>
            </button>
            <div
              className="appearance-btn-group"
              role="group"
              aria-label={t('Theme mode', 'Chế độ giao diện')}
            >
              <button
                type="button"
                className={`btn ${activeTheme === 'light' ? 'active' : ''}`}
                aria-pressed={activeTheme === 'light'}
                onClick={() => handleThemeChange('light')}
              >
                <Sun size={13} aria-hidden="true" />
                <span>{t('Light', 'Sáng')}</span>
              </button>
              <button
                type="button"
                className={`btn ${activeTheme === 'dark' ? 'active' : ''}`}
                aria-pressed={activeTheme === 'dark'}
                onClick={() => handleThemeChange('dark')}
              >
                <Moon size={13} aria-hidden="true" />
                <span>{t('Dark', 'Tối')}</span>
              </button>
              <button
                type="button"
                className={`btn ${activeTheme === 'system' ? 'active' : ''}`}
                aria-pressed={activeTheme === 'system'}
                onClick={() => handleThemeChange('system')}
              >
                <Monitor size={13} aria-hidden="true" />
                <span>{t('System', 'Hệ thống')}</span>
              </button>
            </div>
          </div>
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Light surface', 'Nền sáng')}</div>
          <div className="appearance-btn-group" role="group" aria-label={t('Light surface', 'Nền sáng')}>
            <button
              type="button"
              className={`btn appearance-option ${appearance.style === 'plain' ? 'active' : ''}`}
              aria-pressed={appearance.style === 'plain'}
              disabled={darkActive}
              onClick={() => updateAppearance({ style: 'plain' })}
            >
              <span className="appearance-swatch is-plain swatch-plain" aria-hidden="true" />
              <span>{t('White (default)', 'Trắng (mặc định)')}</span>
            </button>
            <button
              type="button"
              className={`btn appearance-option ${appearance.style === 'warm' ? 'active' : ''}`}
              aria-pressed={appearance.style === 'warm'}
              disabled={darkActive}
              onClick={() => updateAppearance({ style: 'warm' })}
            >
              <span className="appearance-swatch is-warm swatch-warm" aria-hidden="true" />
              <span>{t('Warm paper', 'Giấy ấm')}</span>
            </button>
          </div>
          {darkActive && (
            <p className="appearance-note">
              {t(
                'Applies in light mode; saved for when you switch back.',
                'Áp dụng cho chế độ sáng; lựa chọn sẽ có hiệu lực khi chuyển về giao diện sáng.',
              )}
            </p>
          )}
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Font', 'Phông chữ')}</div>
          <div className="appearance-btn-group" role="group" aria-label={t('Font', 'Phông chữ')}>
            <button
              type="button"
              className={`btn ${appearance.font === 'system' ? 'active' : ''}`}
              aria-pressed={appearance.font === 'system'}
              onClick={() => updateAppearance({ font: 'system' })}
            >
              Segoe UI
            </button>
            <button
              type="button"
              className={`btn ${appearance.font === 'inter' ? 'active' : ''}`}
              aria-pressed={appearance.font === 'inter'}
              onClick={() => updateAppearance({ font: 'inter' })}
            >
              Inter
            </button>
            <button
              type="button"
              className={`btn ${appearance.font === 'bricolage' ? 'active' : ''}`}
              aria-pressed={appearance.font === 'bricolage'}
              onClick={() => updateAppearance({ font: 'bricolage' })}
            >
              Bricolage
            </button>
          </div>
          <div className="appearance-font-preview" aria-hidden="true">
            Tiếng Việt rõ dấu — 12.450 token · 98%
          </div>
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Text size', 'Cỡ chữ')}</div>
          <div className="appearance-btn-group" role="group" aria-label={t('Text size', 'Cỡ chữ')}>
            <button
              type="button"
              className={`btn ${appearance.size === 'standard' ? 'active' : ''}`}
              aria-pressed={appearance.size === 'standard'}
              onClick={() => updateAppearance({ size: 'standard' })}
            >
              {t('Standard (15px)', 'Tiêu chuẩn (15px)')}
            </button>
            <button
              type="button"
              className={`btn ${appearance.size === 'large' ? 'active' : ''}`}
              aria-pressed={appearance.size === 'large'}
              onClick={() => updateAppearance({ size: 'large' })}
            >
              {t('Comfortable (16px)', 'Rộng rãi (16px)')}
            </button>
          </div>
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Motion', 'Chuyển động')}</div>
          <div className="appearance-btn-group" role="group" aria-label={t('Motion', 'Chuyển động')}>
            <button
              type="button"
              className={`btn ${appearance.motion === 'system' ? 'active' : ''}`}
              aria-pressed={appearance.motion === 'system'}
              onClick={() => updateAppearance({ motion: 'system' })}
            >
              {t('System', 'Theo hệ thống')}
            </button>
            <button
              type="button"
              className={`btn ${appearance.motion === 'reduced' ? 'active' : ''}`}
              aria-pressed={appearance.motion === 'reduced'}
              onClick={() => updateAppearance({ motion: 'reduced' })}
            >
              {t('Reduced', 'Giảm chuyển động')}
            </button>
            <button
              type="button"
              className={`btn ${appearance.motion === 'off' ? 'active' : ''}`}
              aria-pressed={appearance.motion === 'off'}
              onClick={() => updateAppearance({ motion: 'off' })}
            >
              {t('Off', 'Tắt')}
            </button>
          </div>
        </div>

        <div className="appearance-section">
          <div className="appearance-section-title">{t('Startup', 'Khởi động')}</div>
          <div className="settings-startup-row">
            <span className="settings-startup-desc">
              {t('Check CLI & models once on app launch', 'Kiểm tra CLI & model 1 lần khi mở app')}
            </span>
            <button
              type="button"
              id="startupCheckToggle"
              className="tbtn settings-startup-toggle"
              aria-pressed={activeCheckOnStartup}
              aria-label={t('Check on startup', 'Kiểm tra lúc khởi động')}
              onClick={handleCheckOnStartupToggle}
            >
              <span className="settings-startup-dot" aria-hidden="true" />
              <span>{activeCheckOnStartup ? t('On', 'Bật') : t('Off', 'Tắt')}</span>
            </button>
          </div>
          {startupSettingError && (
            <p className="appearance-note settings-startup-error" role="alert">
              {startupSettingError}
            </p>
          )}
        </div>

        <div className="appearance-section appearance-footer">
          <button
            type="button"
            className="btn ghost appearance-reset"
            onClick={resetAppearance}
          >
            <RotateCcw size={14} aria-hidden="true" />
            <span>{t('Reset to default', 'Khôi phục mặc định')}</span>
          </button>
        </div>
      </div>
    </div>
  ) : null;

  return (
    <div className="appearance-menu-container">
      <button
        ref={triggerRef}
        type="button"
        className="btn ghost appearance-trigger settings-trigger"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <Settings size={16} className="settings-gear" aria-hidden="true" />
        <span>{t('Settings', 'Cài đặt')}</span>
      </button>

      {modal &&
        (typeof document !== 'undefined' && document.body
          ? createPortal(modal, document.body)
          : modal)}
    </div>
  );
}
