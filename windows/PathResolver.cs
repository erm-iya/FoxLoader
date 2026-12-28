using System;
using System.IO;
using System.Linq;

namespace ErmiyaDesktop
{
    /// <summary>
    /// Shared pure-BCL helpers for download destination resolution, status classification,
    /// and display formatting across WinUI windows and offline contract tests.
    /// </summary>
    public static class PathResolver
    {
        public static string DefaultBasePath()
        {
            return Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                "Downloads",
                "FoxLoader");
        }

        public static string DetectCategory(string? fileName)
        {
            if (string.IsNullOrWhiteSpace(fileName)) return "General";
            var ext = Path.GetExtension(fileName).ToLowerInvariant();
            return ext switch
            {
                ".zip" or ".rar" or ".7z" or ".tar" or ".gz" or ".iso" => "Compressed",
                ".pdf" or ".doc" or ".docx" or ".txt" or ".epub" or ".xlsx" or ".pptx" => "Documents",
                ".mp3" or ".wav" or ".flac" or ".m4a" or ".aac" or ".ogg" => "Music",
                ".exe" or ".msi" or ".apk" or ".deb" or ".dmg" => "Programs",
                ".mp4" or ".mkv" or ".avi" or ".mov" or ".webm" or ".flv" => "Video",
                _ => "General"
            };
        }

        public static string ResolveBaseDirectory(AppSettingsModel? settings)
        {
            var configured = settings?.Engine?.DefaultSavePath?.Trim();
            return !string.IsNullOrEmpty(configured) ? configured : DefaultBasePath();
        }

        public static string ResolveCategoryFolder(AppSettingsModel? settings, string? category)
        {
            var baseDir = ResolveBaseDirectory(settings);
            var normalized = string.IsNullOrWhiteSpace(category) ? "General" : category.Trim();
            if (string.Equals(normalized, "General", StringComparison.OrdinalIgnoreCase))
            {
                return baseDir;
            }

            var configured = settings?.Categories?
                .FirstOrDefault(c => string.Equals(c.Name, normalized, StringComparison.OrdinalIgnoreCase))
                ?.Folder?.Trim();

            if (!string.IsNullOrEmpty(configured))
            {
                return Path.IsPathRooted(configured)
                    ? configured
                    : Path.Combine(baseDir, configured);
            }

            return Path.Combine(baseDir, normalized);
        }

        /// <summary>
        /// Priority: explicit user path > active/detected category folder > default_save_path > Downloads\FoxLoader.
        /// </summary>
        public static string ResolveDownloadDirectory(
            AppSettingsModel? settings,
            string? explicitPath = null,
            string? category = null,
            string? fileName = null)
        {
            if (!string.IsNullOrWhiteSpace(explicitPath))
            {
                return explicitPath.Trim();
            }

            var effectiveCategory = !string.IsNullOrWhiteSpace(category)
                ? category.Trim()
                : DetectCategory(fileName);

            return ResolveCategoryFolder(settings, effectiveCategory);
        }

        public static bool IsActiveTransferStatus(string? status)
        {
            if (string.IsNullOrWhiteSpace(status)) return false;
            return status.StartsWith("Downloading", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Starting", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Resuming", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Connecting", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Finalizing", StringComparison.OrdinalIgnoreCase);
        }

        public static bool IsPausedStatus(string? status)
        {
            return !string.IsNullOrWhiteSpace(status)
                && status.StartsWith("Paused", StringComparison.OrdinalIgnoreCase);
        }

        public static bool IsCompletedStatus(string? status)
        {
            return string.Equals(status, "Completed", StringComparison.OrdinalIgnoreCase);
        }

        public static bool IsFailedStatus(string? status)
        {
            if (string.IsNullOrWhiteSpace(status)) return false;
            return status.Contains("Failed", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Cancelled", StringComparison.OrdinalIgnoreCase)
                || status.StartsWith("Canceled", StringComparison.OrdinalIgnoreCase)
                || status.Contains("Missing from disk", StringComparison.OrdinalIgnoreCase);
        }

        public static string FormatBytes(ulong bytes)
        {
            if (bytes < 1024) return $"{bytes} B";
            if (bytes < 1024UL * 1024UL) return $"{bytes / 1024.0:F1} KB";
            if (bytes < 1024UL * 1024UL * 1024UL) return $"{bytes / (1024.0 * 1024.0):F2} MB";
            return $"{bytes / (1024.0 * 1024.0 * 1024.0):F2} GB";
        }

        public static string FormatSpeed(double bytesPerSec, string? unit)
        {
            var clamped = Math.Max(0, bytesPerSec);
            if (string.Equals(unit, "Bits", StringComparison.OrdinalIgnoreCase))
            {
                var bitsPerSec = clamped * 8.0;
                if (bitsPerSec < 1000.0) return $"{bitsPerSec:F0} bps";
                if (bitsPerSec < 1_000_000.0) return $"{bitsPerSec / 1000.0:F1} Kbps";
                return $"{bitsPerSec / 1_000_000.0:F2} Mbps";
            }

            if (clamped < 1024.0) return $"{clamped:F0} B/s";
            if (clamped < 1024.0 * 1024.0) return $"{clamped / 1024.0:F1} KB/s";
            return $"{clamped / (1024.0 * 1024.0):F2} MB/s";
        }

        public static string FormatRemainingTime(long totalSeconds)
        {
            if (totalSeconds <= 0) return "--";
            if (totalSeconds < 60) return $"{totalSeconds} sec";

            var ts = TimeSpan.FromSeconds(totalSeconds);
            if (ts.TotalHours < 1) return $"{ts.Minutes} min {ts.Seconds} sec";
            if (ts.TotalDays < 1) return $"{ts.Hours} hr {ts.Minutes} min";
            return $"{ts.Days} d {ts.Hours} hr";
        }
    }
}
