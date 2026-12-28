using System;
using System.IO;
using System.Text.Json;

namespace ErmiyaDesktop
{
    public static class FoxLoaderConfig
    {
        private static ushort _port = 2764;

        public static ushort Port
        {
            get => _port;
            set
            {
                if (value >= 1024) _port = value;
            }
        }

        public static string BaseUrl => $"http://127.0.0.1:{Port}";

        static FoxLoaderConfig()
        {
            LoadConfig();
        }

        /// <summary>
        /// Reads the effective loopback port from the single profile owner lock if present,
        /// otherwise falls back to the canonical ~/.FoxLoader/settings.json file (S02, S03).
        /// </summary>
        public static void LoadConfig()
        {
            try
            {
                var livePort = SettingsStorage.TryReadLiveOwnerPort();
                if (livePort.HasValue)
                {
                    _port = livePort.Value;
                    return;
                }

                var settingsPath = Path.Combine(SettingsStorage.ProfileDirectory, "settings.json");
                if (File.Exists(settingsPath))
                {
                    var content = File.ReadAllText(settingsPath).TrimStart('\uFEFF');
                    using var doc = JsonDocument.Parse(content);
                    if (doc.RootElement.TryGetProperty("port", out var portEl) && portEl.TryGetUInt16(out var p) && p >= 1024)
                    {
                        _port = p;
                    }
                }
            }
            catch
            {
                // Keep default port on read failure.
            }
        }
    }
}
