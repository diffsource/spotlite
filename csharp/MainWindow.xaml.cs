using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;

namespace Spotlite;

public partial class MainWindow : Window
{
    public sealed record Row(string Title, string Subtitle, string Kind, ImageSource? Icon, string Glyph, Action Run, string? RevealPath);

    const int HotkeyId = 1;
    public string? HotkeyName { get; private set; }

    public MainWindow()
    {
        InitializeComponent();
        Deactivated += (_, _) => Hide();
        PreviewKeyDown += OnKey;
    }

    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        var h = new WindowInteropHelper(this).Handle;
        HwndSource.FromHwnd(h).AddHook(Hook);
        HotkeyName =
            Native.RegisterHotKey(h, HotkeyId, Native.MOD_ALT | Native.MOD_NOREPEAT, Native.VK_SPACE) ? "Alt+Space" :
            Native.RegisterHotKey(h, HotkeyId, Native.MOD_CONTROL | Native.MOD_NOREPEAT, Native.VK_SPACE) ? "Ctrl+Space" : null;
    }

    protected override void OnClosed(EventArgs e)
    {
        Native.UnregisterHotKey(new WindowInteropHelper(this).Handle, HotkeyId);
        base.OnClosed(e);
    }

    IntPtr Hook(IntPtr hwnd, int msg, IntPtr w, IntPtr l, ref bool handled)
    {
        if (msg == Native.WM_HOTKEY) { if (IsVisible) Hide(); else ShowBar(); handled = true; }
        return IntPtr.Zero;
    }

    public void ShowBar()
    {
        // shortcut: always the primary screen; follow the cursor's monitor when multi-monitor matters.
        var area = SystemParameters.WorkArea;
        Left = area.Left + (area.Width - Width) / 2;
        Top = area.Top + area.Height * 0.2;
        Show();
        Activate();
        Query.Focus();
        Query.SelectAll();
        if (DateTime.Now - Catalog.BuiltAt > TimeSpan.FromMinutes(10)) Catalog.RebuildAsync(RefreshFromCatalog);
    }

    public void RefreshFromCatalog() => Dispatcher.BeginInvoke(() => { if (IsVisible) Refresh(); });

    void OnQueryChanged(object sender, TextChangedEventArgs e) => Refresh();

    void Refresh()
    {
        var q = Query.Text.Trim();
        Placeholder.Visibility = Query.Text.Length == 0 ? Visibility.Visible : Visibility.Collapsed;

        var rows = new List<Row>();
        if (Catalog.Calc(q) is string v)
            rows.Add(new Row("= " + v, "Enter copies the result", "Calculator", null, "\uE8EF", () => Clipboard.SetText(v), null));
        foreach (var it in Catalog.Search(q, 8, Usage.Counts))
        {
            var item = it;
            bool app = item.Kind == ItemKind.App;
            rows.Add(new Row(item.Name, app ? "" : Path.GetDirectoryName(item.Target) ?? "",
                app ? "Application" : item.Kind.ToString(), Native.LoadIcon(item.ShellPath), app ? "" : "\uE8A5",
                () => { Usage.Bump(item.Target); Open(item.ShellPath); }, app ? null : item.Target));
        }
        if (q.Length > 0)
            rows.Add(new Row($"Search the web for “{q}”", "", "Web", null, "\uE774",
                () => Open("https://www.google.com/search?q=" + Uri.EscapeDataString(q)), null));

        Results.ItemsSource = rows;
        Results.SelectedIndex = rows.Count > 0 ? 0 : -1;
        var vis = rows.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        Results.Visibility = vis;
        Divider.Visibility = vis;
    }

    void OnKey(object sender, KeyEventArgs e)
    {
        int n = Results.Items.Count;
        switch (e.Key)
        {
            case Key.Escape: Hide(); break;
            case Key.Down when n > 0: Results.SelectedIndex = (Results.SelectedIndex + 1) % n; Results.ScrollIntoView(Results.SelectedItem); break;
            case Key.Up when n > 0: Results.SelectedIndex = (Results.SelectedIndex - 1 + n) % n; Results.ScrollIntoView(Results.SelectedItem); break;
            case Key.Enter: Execute(Keyboard.Modifiers.HasFlag(ModifierKeys.Control)); break;
            default: return;
        }
        e.Handled = true;
    }

    void OnResultClicked(object sender, MouseButtonEventArgs e) => Execute(false);

    void Execute(bool reveal)
    {
        if (Results.SelectedItem is not Row row) return;
        Hide();
        if (!reveal) row.Run();
        else if (row.RevealPath != null) Process.Start("explorer.exe", $"/select,\"{row.RevealPath}\"");
    }

    static void Open(string target)
    {
        try { Process.Start(new ProcessStartInfo(target) { UseShellExecute = true }); }
        catch (Exception ex) { MessageBox.Show(ex.Message, "Spotlite"); }
    }
}
