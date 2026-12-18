using System;
using System.Collections.Generic;
using System.Data;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;

namespace Spotlite;

public enum ItemKind { App, Folder, File }

public sealed class Item
{
    public Item(string name, string target, ItemKind kind) { Name = name; Target = target; Kind = kind; Lower = name.ToLowerInvariant(); }
    public string Name { get; }
    public string Target { get; } // app: AppsFolder parsing name; file/folder: full path
    public ItemKind Kind { get; }
    public string Lower { get; }
    public string ShellPath => Kind == ItemKind.App ? @"shell:AppsFolder\" + Target : Target;
}

public static class Catalog
{
    const int MaxEntries = 300_000;
    static readonly HashSet<string> SkipDirs = new(StringComparer.OrdinalIgnoreCase)
        { "node_modules", ".git", "bin", "obj", ".venv", "venv", "__pycache__", ".vs", ".idea", "AppData", "$RECYCLE.BIN", "target", "dist", "site-packages", ".next", ".cache" };
    static readonly Regex MathRx = new(@"^[\d\s.+\-*/()%]+$");

    static volatile List<Item> _items = new();
    static int _building;
    public static DateTime BuiltAt { get; private set; } = DateTime.MinValue;
    public static int Count => _items.Count;

    public static void RebuildAsync(Action? done = null)
    {
        if (Interlocked.Exchange(ref _building, 1) == 1) return;
        var t = new Thread(() =>
        {
            try { _items = Build(); BuiltAt = DateTime.Now; }
            finally { Volatile.Write(ref _building, 0); }
            done?.Invoke();
        }) { IsBackground = true };
        t.SetApartmentState(ApartmentState.STA); // Shell.Application COM wants STA
        t.Start();
    }

    static List<Item> Build()
    {
        var items = new List<Item>();
        try
        {
            var seenApps = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("Shell.Application")!)!;
            foreach (dynamic it in shell.NameSpace("shell:AppsFolder").Items())
            {
                string name = it.Name, id = it.Path;
                if (name.Contains("uninstall", StringComparison.OrdinalIgnoreCase) || !seenApps.Add(name)) continue;
                items.Add(new Item(name, id, ItemKind.App));
            }
        }
        catch (Exception) { /* shell unavailable: files still indexed */ }

        var home = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        var roots = new[] { "Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos" }
            .Select(d => Path.Combine(home, d))
            .Append(Environment.GetFolderPath(Environment.SpecialFolder.Desktop))
            .Append(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments))
            .Append(Environment.GetEnvironmentVariable("OneDrive") ?? "")
            .Where(Directory.Exists);

        var opts = new EnumerationOptions { IgnoreInaccessible = true, AttributesToSkip = FileAttributes.Hidden | FileAttributes.System };
        var stack = new Stack<(string Dir, int Depth)>(roots.Select(r => (r, 0)));
        var visited = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        while (stack.Count > 0 && items.Count < MaxEntries)
        {
            var (dir, depth) = stack.Pop();
            if (!visited.Add(Path.GetFullPath(dir).TrimEnd('\\'))) continue;
            if (depth == 0) items.Add(new Item(Path.GetFileName(dir), dir, ItemKind.Folder));
            try
            {
                foreach (var e in new DirectoryInfo(dir).EnumerateFileSystemInfos("*", opts))
                {
                    bool isDir = e is DirectoryInfo;
                    if (isDir && (SkipDirs.Contains(e.Name) || e.Name.StartsWith('.'))) continue;
                    items.Add(new Item(e.Name, e.FullName, isDir ? ItemKind.Folder : ItemKind.File));
                    if (isDir && depth < 12) stack.Push((e.FullName, depth + 1));
                }
            }
            catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
        return items;
    }

    /// <summary>-1 = no match. Prefix > word start > substring > subsequence; shorter names win ties.</summary>
    public static int Score(string name, string q)
    {
        int len = Math.Min(name.Length, 100);
        int i = name.IndexOf(q, StringComparison.Ordinal);
        if (i == 0) return 1000 - len;
        if (i > 0) return (char.IsLetterOrDigit(name[i - 1]) ? 500 : 800) - len;
        int k = 0;
        foreach (char c in name) if (k < q.Length && c == q[k]) k++;
        return k == q.Length ? 200 - len : -1;
    }

    public static List<Item> Search(string query, int max, IReadOnlyDictionary<string, int> usage)
    {
        var q = query.Trim().ToLowerInvariant();
        if (q.Length == 0) return new();
        var top = new PriorityQueue<Item, int>(); // min-heap holding the best `max`
        foreach (var it in _items)
        {
            int s = Score(it.Lower, q);
            if (s < 0) continue;
            s += it.Kind switch { ItemKind.App => 300, ItemKind.Folder => 50, _ => 0 };
            if (usage.TryGetValue(it.Target, out var n)) s += Math.Min(n * 60, 600);
            if (top.Count < max) top.Enqueue(it, s);
            else if (top.TryPeek(out _, out var worst) && s > worst) top.EnqueueDequeue(it, s);
        }
        var result = new List<Item>(top.Count);
        while (top.Count > 0) result.Add(top.Dequeue());
        result.Reverse();
        return result;
    }

    public static string? Calc(string q)
    {
        q = q.Trim();
        if (!MathRx.IsMatch(q) || !q.Any(char.IsDigit) || !q.Skip(1).Any(c => "+-*/%".Contains(c))) return null;
        try { return Convert.ToDouble(new DataTable().Compute(q, null), CultureInfo.InvariantCulture).ToString("G12", CultureInfo.InvariantCulture); }
        catch (Exception) { return null; }
    }
}

public static class Usage
{
    static readonly string FilePath = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Spotlite", "usage.json");
    public static Dictionary<string, int> Counts { get; } = Load();

    static Dictionary<string, int> Load()
    {
        try { return JsonSerializer.Deserialize<Dictionary<string, int>>(File.ReadAllText(FilePath)) ?? new(); }
        catch (Exception) { return new(); }
    }

    public static void Bump(string key)
    {
        Counts[key] = Counts.GetValueOrDefault(key) + 1;
        try { Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!); File.WriteAllText(FilePath, JsonSerializer.Serialize(Counts)); }
        catch (IOException) { }
    }
}
