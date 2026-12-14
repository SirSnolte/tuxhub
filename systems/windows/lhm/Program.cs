// tuxhub-systems-lhm: one JSON request per line on standard input, one
// answer per line on standard output.
//
//   {"cmd":"scan"}                      -> {"fans":[...],"sensors":[...]}
//   {"cmd":"set","id":"…","percent":N}  -> {"ok":true}
//   {"cmd":"default","id":"…"}          -> {"ok":true}   (back to the board)
//   {"cmd":"quit"}                      -> every fan back, then it ends
//
// `--fake` runs without LibreHardwareMonitor: two fans that follow their
// output, for tests under Wine. Without PawnIO, LibreHardwareMonitor sees
// only graphics cards; that is reported, not an error.

using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text;

namespace TuxhubSystemsLhm
{
    interface IHardware : IDisposable
    {
        string Scan();
        bool Set(string id, int percent);
        bool Default(string id);
        void DefaultAll();
    }

    static class Json
    {
        public static string Str(string s)
        {
            var b = new StringBuilder("\"");
            foreach (var c in s)
            {
                if (c == '"' || c == '\\') b.Append('\\').Append(c);
                else if (c < 0x20) b.Append("\\u").Append(((int)c).ToString("x4"));
                else b.Append(c);
            }
            return b.Append('"').ToString();
        }

        public static string Num(float? v) =>
            v.HasValue && !float.IsNaN(v.Value) && !float.IsInfinity(v.Value)
                ? v.Value.ToString("0.###", CultureInfo.InvariantCulture)
                : "null";

        // The requests are flat objects of strings and numbers.
        public static Dictionary<string, string> Parse(string line)
        {
            var d = new Dictionary<string, string>();
            int i = 0;
            string Read()
            {
                while (i < line.Length && " \t{},:".IndexOf(line[i]) >= 0) i++;
                if (i >= line.Length) return "";
                if (line[i] == '"')
                {
                    var b = new StringBuilder();
                    for (i++; i < line.Length && line[i] != '"'; i++)
                    {
                        if (line[i] == '\\' && i + 1 < line.Length) i++;
                        b.Append(line[i]);
                    }
                    i++;
                    return b.ToString();
                }
                int start = i;
                while (i < line.Length && ",}".IndexOf(line[i]) < 0) i++;
                return line.Substring(start, i - start).Trim();
            }
            while (i < line.Length)
            {
                var key = Read();
                if (key == "") break;
                d[key] = Read();
            }
            return d;
        }
    }

    class Fake : IHardware
    {
        readonly Dictionary<string, int?> outputs = new Dictionary<string, int?> { ["fake/fan/0"] = null, ["fake/fan/1"] = null };

        public string Scan()
        {
            var fans = outputs.Select(kv =>
            {
                var pct = kv.Value ?? 40;
                return "{\"id\":" + Json.Str("lhm:" + kv.Key) + ",\"name\":" + Json.Str("Fan " + kv.Key.Last()) +
                       ",\"device\":\"board\",\"rpm\":" + (pct * 18) + ",\"percent\":" + pct + ",\"controllable\":true}";
            });
            return "{\"fans\":[" + string.Join(",", fans) + "],\"sensors\":[{\"id\":\"lhm:fake/cpu/temp/0\",\"label\":\"CPU Package\",\"device\":\"cpu\",\"celsius\":45}],\"pawnio\":false}";
        }

        public bool Set(string id, int percent)
        {
            var key = id.StartsWith("lhm:") ? id.Substring(4) : id;
            if (!outputs.ContainsKey(key)) return false;
            outputs[key] = percent;
            return true;
        }

        public bool Default(string id)
        {
            var key = id.StartsWith("lhm:") ? id.Substring(4) : id;
            if (!outputs.ContainsKey(key)) return false;
            outputs[key] = null;
            return true;
        }

        public void DefaultAll()
        {
            foreach (var k in outputs.Keys.ToList()) outputs[k] = null;
        }

        public void Dispose() { }
    }

    class Real : IHardware
    {
        readonly LibreHardwareMonitor.Hardware.Computer computer = new LibreHardwareMonitor.Hardware.Computer
        {
            IsCpuEnabled = true,
            IsGpuEnabled = true,
            IsMotherboardEnabled = true,
            IsControllerEnabled = true,
        };

        public Real() => computer.Open();

        IEnumerable<LibreHardwareMonitor.Hardware.IHardware> All()
        {
            foreach (var h in computer.Hardware)
            {
                h.Update();
                yield return h;
                foreach (var s in h.SubHardware)
                {
                    s.Update();
                    yield return s;
                }
            }
        }

        static string Device(LibreHardwareMonitor.Hardware.HardwareType t)
        {
            switch (t)
            {
                case LibreHardwareMonitor.Hardware.HardwareType.Cpu: return "cpu";
                case LibreHardwareMonitor.Hardware.HardwareType.GpuAmd:
                case LibreHardwareMonitor.Hardware.HardwareType.GpuNvidia:
                case LibreHardwareMonitor.Hardware.HardwareType.GpuIntel: return "gpu";
                case LibreHardwareMonitor.Hardware.HardwareType.Cooler: return "cooler";
                default: return "board";
            }
        }

        public string Scan()
        {
            var fans = new List<string>();
            var sensors = new List<string>();
            foreach (var h in All())
            {
                var all = h.Sensors;
                foreach (var s in all)
                {
                    var id = "lhm:" + s.Identifier;
                    if (s.SensorType == LibreHardwareMonitor.Hardware.SensorType.Temperature)
                        sensors.Add("{\"id\":" + Json.Str(id) + ",\"label\":" + Json.Str(s.Name) + ",\"device\":\"" + Device(h.HardwareType) + "\",\"celsius\":" + Json.Num(s.Value) + "}");
                    if (s.SensorType == LibreHardwareMonitor.Hardware.SensorType.Control)
                    {
                        // The speed sensor with the same index, if there is one.
                        var tach = all.FirstOrDefault(x => x.SensorType == LibreHardwareMonitor.Hardware.SensorType.Fan && x.Index == s.Index);
                        var can = s.Control != null;
                        fans.Add("{\"id\":" + Json.Str(id) + ",\"name\":" + Json.Str(s.Name) + ",\"device\":\"" + Device(h.HardwareType) +
                                 "\",\"rpm\":" + Json.Num(tach?.Value) + ",\"percent\":" + Json.Num(s.Value) + ",\"controllable\":" + (can ? "true" : "false") + "}");
                    }
                }
            }
            var board = computer.Hardware.Any(h => h.HardwareType == LibreHardwareMonitor.Hardware.HardwareType.Motherboard && h.SubHardware.Length > 0);
            return "{\"fans\":[" + string.Join(",", fans) + "],\"sensors\":[" + string.Join(",", sensors) + "],\"pawnio\":" + (board ? "true" : "false") + "}";
        }

        LibreHardwareMonitor.Hardware.IControl? Find(string id)
        {
            var key = id.StartsWith("lhm:") ? id.Substring(4) : id;
            return All().SelectMany(h => h.Sensors).FirstOrDefault(s => s.Identifier.ToString() == key)?.Control;
        }

        public bool Set(string id, int percent)
        {
            var c = Find(id);
            if (c == null) return false;
            c.SetSoftware(Math.Max(0, Math.Min(100, percent)));
            return true;
        }

        public bool Default(string id)
        {
            var c = Find(id);
            if (c == null) return false;
            c.SetDefault();
            return true;
        }

        public void DefaultAll()
        {
            foreach (var s in All().SelectMany(h => h.Sensors))
                s.Control?.SetDefault();
        }

        public void Dispose()
        {
            DefaultAll();
            computer.Close();
        }
    }

    static class Program
    {
        // Kept out of Main: the fake mode never loads LibreHardwareMonitor.
        [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
        static IHardware MakeReal() => new Real();

        static int Main(string[] args)
        {
            using IHardware hw = args.Contains("--fake") ? new Fake() : MakeReal();
            // Ctrl+C and the end of the service give every fan back.
            Console.CancelKeyPress += (_, e) => hw.DefaultAll();
            AppDomain.CurrentDomain.ProcessExit += (_, e) => hw.DefaultAll();
            string? line;
            while ((line = Console.ReadLine()) != null)
            {
                if (line.Length > 65536) { Console.WriteLine("{\"error\":\"too long\"}"); continue; }
                var r = Json.Parse(line);
                r.TryGetValue("cmd", out var cmd);
                r.TryGetValue("id", out var id);
                id ??= "";
                string answer;
                try
                {
                    switch (cmd)
                    {
                        case "scan": answer = hw.Scan(); break;
                        case "set":
                            var ok = int.TryParse(r.TryGetValue("percent", out var p) ? p : "", NumberStyles.Integer, CultureInfo.InvariantCulture, out var pct)
                                     && pct >= 0 && pct <= 100 && hw.Set(id, pct);
                            answer = ok ? "{\"ok\":true}" : "{\"error\":\"invalid\"}";
                            break;
                        case "default": answer = hw.Default(id) ? "{\"ok\":true}" : "{\"error\":\"invalid\"}"; break;
                        case "quit":
                            hw.DefaultAll();
                            Console.WriteLine("{\"ok\":true}");
                            return 0;
                        default: answer = "{\"error\":\"unknown command\"}"; break;
                    }
                }
                catch (Exception e)
                {
                    answer = "{\"error\":" + Json.Str(e.Message) + "}";
                }
                Console.WriteLine(answer);
                Console.Out.Flush();
            }
            hw.DefaultAll();
            return 0;
        }
    }
}
