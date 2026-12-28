using System;
using System.Collections.Generic;
using System.IO;
using System.Text.Json;
using Microsoft.UI.Xaml;

namespace ErmiyaDesktop.Localization
{
    public class LanguageManager
    {
        private static LanguageManager? _instance;
        public static LanguageManager Instance => _instance ??= new LanguageManager();

        public event EventHandler? LanguageChanged;

        private Dictionary<string, string> _strings = new();
        private Dictionary<string, string> _fallbackStrings = new();
        private string _currentLanguage = "en";
        private string _savedLanguage = "en";

        public string CurrentLanguage => _currentLanguage;
        public string SavedLanguage => _savedLanguage;

        public FlowDirection CurrentFlowDirection =>
            (_currentLanguage == "fa" || _currentLanguage == "ku") ? FlowDirection.RightToLeft : FlowDirection.LeftToRight;

        private LanguageManager()
        {
            LoadFallbackEnglish();
            _savedLanguage = LoadSavedLanguagePreference();
            _currentLanguage = _savedLanguage;
            LoadLanguageStrings(_currentLanguage);
        }

        /// <summary>
        /// Previews a language in memory without writing language.cfg (S04).
        /// </summary>
        public void PreviewLanguage(string langCode, bool notify = true)
        {
            if (string.IsNullOrWhiteSpace(langCode)) langCode = "en";
            _currentLanguage = langCode.ToLowerInvariant();
            LoadLanguageStrings(_currentLanguage);
            if (notify)
            {
                LanguageChanged?.Invoke(this, EventArgs.Empty);
            }
        }

        /// <summary>
        /// Applies and persists the language to language.cfg (S04).
        /// </summary>
        public void CommitLanguage(string langCode, bool notify = true)
        {
            if (string.IsNullOrWhiteSpace(langCode)) langCode = "en";
            _currentLanguage = langCode.ToLowerInvariant();
            _savedLanguage = _currentLanguage;
            LoadLanguageStrings(_currentLanguage);
            SaveLanguagePreference(_currentLanguage);
            if (notify)
            {
                LanguageChanged?.Invoke(this, EventArgs.Empty);
            }
        }

        public void SetLanguage(string langCode, bool notify = true)
        {
            CommitLanguage(langCode, notify);
        }

        public void RevertLanguage()
        {
            if (_currentLanguage != _savedLanguage)
            {
                PreviewLanguage(_savedLanguage, notify: true);
            }
        }

        public string Get(string key, string? defaultVal = null)
        {
            if (_strings.TryGetValue(key, out var val) && !string.IsNullOrWhiteSpace(val))
            {
                return val;
            }
            if (_fallbackStrings.TryGetValue(key, out var fallback) && !string.IsNullOrWhiteSpace(fallback))
            {
                return fallback;
            }
            return defaultVal ?? key;
        }

        private void LoadLanguageStrings(string lang)
        {
            _strings.Clear();
            string path = Path.Combine(AppContext.BaseDirectory, "Localization", $"{lang}.json");
            if (!File.Exists(path))
            {
                path = Path.Combine(AppContext.BaseDirectory, $"{lang}.json");
            }

            if (File.Exists(path))
            {
                try
                {
                    string json = File.ReadAllText(path);
                    var dict = JsonSerializer.Deserialize<Dictionary<string, string>>(json);
                    if (dict != null)
                    {
                        _strings = dict;
                    }
                }
                catch { }
            }
        }

        private void LoadFallbackEnglish()
        {
            _fallbackStrings.Clear();
            string path = Path.Combine(AppContext.BaseDirectory, "Localization", "en.json");
            if (File.Exists(path))
            {
                try
                {
                    string json = File.ReadAllText(path);
                    var dict = JsonSerializer.Deserialize<Dictionary<string, string>>(json);
                    if (dict != null)
                    {
                        _fallbackStrings = dict;
                    }
                }
                catch { }
            }
        }

        private string LoadSavedLanguagePreference()
        {
            try
            {
                string configPath = Path.Combine(SettingsStorage.ProfileDirectory, "language.cfg");
                if (File.Exists(configPath))
                {
                    string lang = File.ReadAllText(configPath).Trim();
                    if (!string.IsNullOrEmpty(lang)) return lang.ToLowerInvariant();
                }
            }
            catch { }
            return "en";
        }

        private void SaveLanguagePreference(string lang)
        {
            try
            {
                string dir = SettingsStorage.ProfileDirectory;
                Directory.CreateDirectory(dir);
                File.WriteAllText(Path.Combine(dir, "language.cfg"), lang);
            }
            catch { }
        }
    }
}
