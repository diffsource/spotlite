using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Threading;
using System.Windows;
using System.Windows.Interop;
using Microsoft.Win32;
using WinForms = System.Windows.Forms;

namespace Spotlite;

public partial class App : Application
{
    const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    Mutex? _mutex;
    WinForms.NotifyIcon? _tray;

    protected override void OnStartup(StartupEventArgs e)
    {
        base.OnStartup(e);
        if (e.Args.Contains("--selftest")) { Shutdown(SelfTest()); return; }

        _mutex = new Mutex(true, "Spotlite.SingleInstance", out bool first);
        if (!first) { Shutdown(); return; }

        var win = new MainWindow();
        new WindowInteropHelper(win).EnsureHandle(); // registers the hotkey without showing
        Catalog.RebuildAsync(win.RefreshFromCatalog);

        var menu = new WinForms.ContextMenuStrip();
        menu.Items.Add("Open", null, (_, _) => win.ShowBar());
        menu.Items.Add("Rebuild index", null, (_, _) => Catalog.RebuildAsync(win.RefreshFromCatalog));
        var auto = new WinForms.ToolStripMenuItem("Start with Windows") { Checked = AutoStart };
        auto.Click += (_, _) => { AutoStart = !AutoStart; auto.Checked = AutoStart; };
        menu.Items.Add(auto);
        menu.Items.Add(new WinForms.ToolStripSeparator());
        menu.Items.Add("Quit", null, (_, _) => Shutdown());

        var hotkey = win.HotkeyName ?? "no hotkey (Alt+Space and Ctrl+Space are taken)";
        _tray = new WinForms.NotifyIcon
        {
            Icon = System.Drawing.SystemIcons.Application,
            Text = "Spotlite: " + hotkey,
            ContextMenuStrip = menu,
            Visible = true,
        };
        _tray.MouseClick += (_, a) => { if (a.Button == WinForms.MouseButtons.Left) win.ShowBar(); };
        _tray.ShowBalloonTip(3000, "Spotlite is running", "Press " + hotkey + " to search.", WinForms.ToolTipIcon.None);
    }

    protected override void OnExit(ExitEventArgs e)
    {
        if (_tray != null) _tray.Visible = false;
        base.OnExit(e);
    }

    static bool AutoStart
    {
        get => Registry.CurrentUser.OpenSubKey(RunKey)?.GetValue("Spotlite") != null;
        set
        {
            using var k = Registry.CurrentUser.CreateSubKey(RunKey);
            if (value) k.SetValue("Spotlite", $"\"{Environment.ProcessPath}\"");
            else k.DeleteValue("Spotlite", false);
        }
    }

    // `Spotlite.exe --selftest`: ranking/calc asserts plus a real index build; exit code 0 = pass.
    static int SelfTest()
    {
        static void Check(bool ok, string what) { if (!ok) throw new Exception("FAIL: " + what); }
        try
        {
            Check(Catalog.Score("chrome", "chr") > Catalog.Score("google chrome", "chr"), "prefix beats word start");
            Check(Catalog.Score("google chrome", "chr") > Catalog.Score("synchronize", "chr"), "word start beats substring");
            Check(Catalog.Score("synchronize", "chr") > Catalog.Score("visual studio code", "vsc"), "substring beats subsequence");
            Check(Catalog.Score("visual studio code", "vsc") >= 0, "subsequence matches");
            Check(Catalog.Score("notepad", "xyz") < 0, "no match");
            Check(Catalog.Calc("2+3*4") == "14", "calc precedence");
            Check(Catalog.Calc("7/2") == "3.5", "calc division");
            Check(Catalog.Calc("(1.5+1)*2") == "5", "calc decimals");
            Check(Catalog.Calc("hello") == null && Catalog.Calc("42") == null && Catalog.Calc("-5") == null, "calc rejects non-math");

            using var done = new ManualResetEventSlim();
            var sw = Stopwatch.StartNew();
            Catalog.RebuildAsync(done.Set);
            Check(done.Wait(TimeSpan.FromMinutes(3)), "index built in time");
            Console.WriteLine($"indexed {Catalog.Count} items in {sw.ElapsedMilliseconds} ms");
            foreach (var q in new[] { "note", "settings", "calc", "down" })
            {
                sw.Restart();
                var r = Catalog.Search(q, 8, new Dictionary<string, int>());
                Console.WriteLine($"'{q}' {sw.ElapsedMilliseconds} ms: {string.Join(" | ", r.Select(i => $"{i.Name} [{i.Kind}]"))}");
            }
            Check(Catalog.Search("settings", 8, new Dictionary<string, int>()).Any(i => i.Kind == ItemKind.App), "finds Store apps");

            // Render the bar offscreen to a PNG so the UI can be checked without showing it.
            var win = new MainWindow();
            win.Query.Text = "code";
            var root = (FrameworkElement)win.Content;
            root.Measure(new Size(win.Width, double.PositiveInfinity));
            root.Arrange(new Rect(root.DesiredSize));
            root.UpdateLayout();
            var rtb = new System.Windows.Media.Imaging.RenderTargetBitmap((int)root.ActualWidth, (int)root.ActualHeight, 96, 96, System.Windows.Media.PixelFormats.Pbgra32);
            rtb.Render(root);
            var png = new System.Windows.Media.Imaging.PngBitmapEncoder();
            png.Frames.Add(System.Windows.Media.Imaging.BitmapFrame.Create(rtb));
            var shot = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "spotlite-selftest.png");
            using (var fs = System.IO.File.Create(shot)) png.Save(fs);
            Console.WriteLine("snapshot " + shot);
            Console.WriteLine("ok");
            return 0;
        }
        catch (Exception ex) { Console.WriteLine(ex.Message); return 1; }
    }
}
