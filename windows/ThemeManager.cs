using System;
using System.IO;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace ErmiyaDesktop
{
    public static class ThemeManager
    {
        private static string _savedTheme = "System Settings";
        private static bool _hasCapturedDefaultBrushes = false;
        private static object? _origSystemAccentColor;
        private static object? _origAccentColor;
        private static object? _origAccentFill;
        private static object? _origAccentText;
        private static object? _origAccentButtonBg;

        public static string CurrentTheme { get; private set; } = "System Settings";
        public static string SavedTheme => _savedTheme;
        public static ElementTheme CurrentElementTheme { get; private set; } = ElementTheme.Default;

        public static void Initialize()
        {
            _savedTheme = LoadSavedTheme();
            ApplyVisuals(_savedTheme);
        }

        /// <summary>
        /// Previews a theme in memory without persisting it to theme.cfg (S04).
        /// </summary>
        public static void PreviewTheme(string theme)
        {
            ApplyVisuals(theme);
        }

        /// <summary>
        /// Applies and persists the theme to theme.cfg (S04).
        /// </summary>
        public static void CommitTheme(string theme)
        {
            if (string.IsNullOrWhiteSpace(theme)) theme = "System Settings";
            _savedTheme = theme;
            SaveTheme(theme);
            ApplyVisuals(theme);
        }

        public static void ApplyTheme(string theme)
        {
            CommitTheme(theme);
        }

        public static void RevertTheme()
        {
            ApplyVisuals(_savedTheme);
        }

        private static void CaptureDefaultBrushes()
        {
            if (_hasCapturedDefaultBrushes) return;
            try
            {
                var res = Application.Current.Resources;
                if (res.TryGetValue("SystemAccentColor", out var sac)) _origSystemAccentColor = sac;
                if (res.TryGetValue("AccentColor", out var ac)) _origAccentColor = ac;
                if (res.TryGetValue("AccentFillColorDefaultBrush", out var af)) _origAccentFill = af;
                if (res.TryGetValue("AccentTextFillColorPrimaryBrush", out var at)) _origAccentText = at;
                if (res.TryGetValue("AccentButtonBackground", out var ab)) _origAccentButtonBg = ab;
                _hasCapturedDefaultBrushes = true;
            }
            catch { }
        }

        private static void RestoreDefaultBrushes()
        {
            if (!_hasCapturedDefaultBrushes) return;
            try
            {
                var res = Application.Current.Resources;
                if (_origSystemAccentColor != null) res["SystemAccentColor"] = _origSystemAccentColor;
                else res.Remove("SystemAccentColor");
                if (_origAccentColor != null) res["AccentColor"] = _origAccentColor;
                else res.Remove("AccentColor");
                if (_origAccentFill != null) res["AccentFillColorDefaultBrush"] = _origAccentFill;
                else res.Remove("AccentFillColorDefaultBrush");
                if (_origAccentText != null) res["AccentTextFillColorPrimaryBrush"] = _origAccentText;
                else res.Remove("AccentTextFillColorPrimaryBrush");
                if (_origAccentButtonBg != null) res["AccentButtonBackground"] = _origAccentButtonBg;
                else res.Remove("AccentButtonBackground");
            }
            catch { }
        }

        private static void ApplyVisuals(string theme)
        {
            if (string.IsNullOrWhiteSpace(theme)) theme = "System Settings";
            CurrentTheme = theme;
            CaptureDefaultBrushes();

            ElementTheme elemTheme = ElementTheme.Default;
            Color? accentColor = null;

            switch (theme)
            {
                case "Dark":
                    elemTheme = ElementTheme.Dark;
                    accentColor = Color.FromArgb(255, 76, 175, 80);
                    break;

                case "Light":
                    elemTheme = ElementTheme.Light;
                    break;

                case "Dark Teal":
                    elemTheme = ElementTheme.Dark;
                    accentColor = Color.FromArgb(255, 0, 188, 165);
                    break;

                case "Light Teal":
                    elemTheme = ElementTheme.Light;
                    accentColor = Color.FromArgb(255, 0, 137, 123);
                    break;

                default:
                    elemTheme = ElementTheme.Default;
                    break;
            }

            CurrentElementTheme = elemTheme;

            if (accentColor.HasValue)
            {
                try
                {
                    var color = accentColor.Value;
                    var res = Application.Current.Resources;
                    res["SystemAccentColor"] = color;
                    res["AccentColor"] = color;

                    var brush = new SolidColorBrush(color);
                    res["AccentFillColorDefaultBrush"] = brush;
                    res["AccentTextFillColorPrimaryBrush"] = brush;
                    res["AccentButtonBackground"] = brush;
                }
                catch { }
            }
            else
            {
                RestoreDefaultBrushes();
            }

            try
            {
                if (App.MainWindowInstance?.Content is FrameworkElement root)
                {
                    root.RequestedTheme = elemTheme;
                }
            }
            catch { }
        }

        public static void ApplyToElement(FrameworkElement? element)
        {
            if (element != null)
            {
                element.RequestedTheme = CurrentElementTheme;
            }
        }

        private static string LoadSavedTheme()
        {
            try
            {
                string path = Path.Combine(SettingsStorage.ProfileDirectory, "theme.cfg");
                if (File.Exists(path))
                {
                    var t = File.ReadAllText(path).Trim();
                    if (!string.IsNullOrEmpty(t)) return t;
                }
            }
            catch { }
            return "System Settings";
        }

        private static void SaveTheme(string theme)
        {
            try
            {
                string dir = SettingsStorage.ProfileDirectory;
                Directory.CreateDirectory(dir);
                File.WriteAllText(Path.Combine(dir, "theme.cfg"), theme);
            }
            catch { }
        }
    }
}
