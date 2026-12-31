using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Storage.Pickers;
using Windows.Storage.Streams;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record Photo(int Id, string Name, string Path, int Width, int Height, long Bytes,
        int Stack, int Rank, int Count, int Exact, int Score, double Focus, bool Soft, double Clipped,
        double Contrast, string Pick);

    private const int PageSize = 24;
    private readonly ComboBox mode = Menu("Similarity", 2, "Exact only", "Strict", "Balanced", "Broad");
    private readonly ComboBox filter = Menu("Filter", 0, "All photos", "Stacks", "Exact copies", "Possibly blurry", "Unmarked", "Keep", "Pass");
    private readonly ComboBox sort = Menu("Sort by", 0, "Stack", "Top scores", "Soft first", "File name");
    private readonly CheckBox recursive = new() { Content = "Subfolders", IsChecked = true };
    private readonly TextBox search = new() { PlaceholderText = "Search file or path", MaxLength = 260 };
    private readonly DispatcherTimer searchDelay = new() { Interval = TimeSpan.FromMilliseconds(200) };
    private readonly TextBlock count = Caption("");
    private readonly TextBlock keeperCount = Caption("");
    private readonly TextBlock activity = Wrapped("");
    private readonly TextBlock issues = Wrapped("");
    private readonly TextBlock empty = Wrapped("Choose files or a folder to start a local light table. Originals stay in place.");
    private readonly TextBlock noKeepers = Wrapped("Choose a frame in Compare and mark it Keep.");
    private readonly GridView gallery = Tiles();
    private readonly GridView keepers = Tiles();
    private readonly CheckBox singles = new() { Content = "Include single photos" };
    private readonly ComboBox columns = Menu("Sheet columns", 2, "2 columns", "3 columns", "4 columns", "5 columns", "6 columns");
    private readonly List<Control> blocked = [];
    private readonly List<(FrameworkElement Bar, TextBlock Status, Button Stop)> indicators = [];
    private readonly List<Button> undoButtons = [];
    private readonly PhotoPane left = new("A · Current photo");
    private readonly PhotoPane right = new("B · Reference");
    private readonly Button pin = new() { Content = "Pin A" };
    private readonly Button swap = new() { Content = "Review B" };
    private readonly List<Button> markButtons = [];
    private readonly TextBlock position = Label("Select a photo in Light table.");
    private readonly JsonSerializerOptions json = new() { PropertyNameCaseInsensitive = true };
    private Photo[] photos = [];
    private int current = -1, page, gridPage, keptPage;
    private int gridRevision;
    private int? pinned, reference;
    private bool busy, cancelRequested, dirty, refreshing, pendingRefresh;

    private static ComboBox Menu(string name, int selected, params string[] options)
    {
        var result = new ComboBox { ItemsSource = options, SelectedIndex = selected, MinWidth = 100 };
        AutomationProperties.SetName(result, name);
        ToolTipService.SetToolTip(result, name);
        return result;
    }

    private static GridView Tiles() => new()
    {
        IsItemClickEnabled = true, SelectionMode = ListViewSelectionMode.None,
        IsSwipeEnabled = false, Padding = new Thickness(0, 2, 0, 2)
    };

    private static TextBlock Wrapped(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap };

    private static StackPanel Bar(params UIElement[] items)
    {
        var panel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private static Grid Stack(FrameworkElement top, FrameworkElement body, FrameworkElement bottom)
    {
        var grid = new Grid { RowSpacing = 12 };
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition());
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(body, 1);
        Grid.SetRow(bottom, 2);
        grid.Children.Add(top);
        grid.Children.Add(body);
        grid.Children.Add(bottom);
        return grid;
    }

    private static Grid Split(FrameworkElement first, FrameworkElement second, double? rightWidth = null)
    {
        var layout = new Grid { ColumnSpacing = 12 };
        layout.ColumnDefinitions.Add(new ColumnDefinition());
        layout.ColumnDefinitions.Add(new ColumnDefinition { Width = rightWidth.HasValue
            ? new GridLength(rightWidth.Value) : new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(second, 1);
        layout.Children.Add(first);
        layout.Children.Add(second);
        return layout;
    }

    private void Page(int number, string title, string glyph, FrameworkElement body, FrameworkElement commands)
    {
        var content = new ContentControl { Content = body, HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch };
        var header = new ContentControl { Content = commands };
        blocked.Add(content);
        blocked.Add(header);
        var stop = new Button { Content = "Stop" };
        stop.Click += (_, _) => cancelRequested = true;
        var status = Label("Working…");
        var progress = Row(new ProgressRing { IsActive = true, Width = 22, Height = 22 }, status, stop);
        progress.Visibility = Visibility.Collapsed;
        indicators.Add((progress, status, stop));
        var layout = new Grid { RowSpacing = 8 };
        layout.RowDefinitions.Add(new RowDefinition());
        layout.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(progress, 1);
        layout.Children.Add(content);
        layout.Children.Add(progress);
        AddPage(title, glyph, layout, async () =>
        {
            page = number;
            if (busy) pendingRefresh = true;
            else await RunAsync(RefreshAsync);
        }, header);
    }

    private Button ButtonFor(string title, Func<Task> action, bool primary = false) =>
        ActionButton(title, () => RunAsync(action), primary);

    private Button UndoButton()
    {
        var button = new Button { Content = "Undo", IsEnabled = false };
        button.Click += async (_, _) => await GuardAsync(() => RunAsync(() => UpdateAsync(new { op = "undo" })));
        undoButtons.Add(button);
        return button;
    }

    private async Task RunAsync(Func<Task> action)
    {
        if (busy) return;
        busy = true;
        searchDelay.Stop();
        cancelRequested = false;
        foreach (var control in blocked) control.IsEnabled = false;
        foreach (var (bar, status, stop) in indicators)
        {
            bar.Visibility = Visibility.Visible;
            status.Text = "Working…";
            stop.Visibility = Visibility.Collapsed;
        }
        try
        {
            await action();
            if (pendingRefresh) await RefreshAsync();
        }
        finally
        {
            foreach (var control in blocked) control.IsEnabled = true;
            foreach (var (bar, _, _) in indicators) bar.Visibility = Visibility.Collapsed;
            busy = false;
        }
    }

    private void BuildPages()
    {
        ReceivePathsAsync = paths => busy
            ? throw new InvalidOperationException("Wait for the current photo task to finish.")
            : RunAsync(() => ImportAsync(paths));
        ConnectReviewInput();
        AutomationProperties.SetName(search, "Search photos by file name or path");
        AutomationProperties.SetName(gallery, "Photo stacks");
        AutomationProperties.SetName(keepers, "Kept frames");
        var toolbar = Row(Bar(mode, filter, sort), search, Bar(ButtonFor("Find", FilterAsync), ButtonFor("Show all", ShowAllAsync)));
        search.TextChanged += (_, _) =>
        {
            searchDelay.Stop();
            if (!busy && page == 0) searchDelay.Start();
        };
        searchDelay.Tick += async (_, _) =>
        {
            searchDelay.Stop();
            if (!busy && page == 0) await GuardAsync(FilterAsync);
        };
        search.KeyDown += async (_, args) =>
        {
            if (args.Key != Windows.System.VirtualKey.Enter) return;
            args.Handled = true;
            await GuardAsync(FilterAsync);
        };
        mode.SelectionChanged += async (_, _) => await GuardAsync(() => RunAsync(async () =>
        {
            gridPage = 0;
            await UpdateAsync(new { op = "regroup", mode = mode.SelectedIndex });
        }));
        filter.SelectionChanged += async (_, _) => await GuardAsync(() => RunAsync(FilterAsync));
        sort.SelectionChanged += async (_, _) => await GuardAsync(() => RunAsync(FilterAsync));
        foreach (var grid in new[] { gallery, keepers })
        {
            grid.ItemClick += (_, args) =>
            {
                if (!busy && args.ClickedItem is FrameworkElement { Tag: int id })
                {
                    current = id;
                    GoTo(1);
                }
            };
        }
        var table = Stack(new StackPanel { Spacing = 8, Children = { toolbar, tableStatus, reviewProgress } },
            GalleryWithHint(gallery, empty), Pager(false));
        var files = ButtonFor("Add photos", AddFilesAsync, true);
        var folder = ButtonFor("Add folder", AddFolderAsync);
        var reset = ButtonFor("New table", async () =>
        {
            if (photos.Length > 0 && !await ConfirmAsync("Clear the table?", "Unsaved marks will be lost. No source files will change.", "Clear table")) return;
            pinned = reference = null;
            left.Loaded = right.Loaded = null;
            left.Image.Source = right.Image.Source = null;
            left.View.ChangeView(0, 0, 1, true);
            right.View.ChangeView(0, 0, 1, true);
            zoomLevel.Value = 1;
            keepers.Items.Clear();
            ++stripRevision;
            strip.Children.Clear();
            previewErrors.Clear();
            previewIssues.Text = "";
            current = -1;
            keptPage = gridPage = 0;
            search.Text = "";
            filter.SelectedIndex = 0;
            await UpdateAsync(new { op = "reset" });
        });
        Page(0, "Light table", "\uE91B", table, Bar(recursive, reset, folder, files));
        BuildCompare();
        BuildKeepers();
        BuildActivity();
        CanClosePreviewAsync = async () =>
        {
            if (busy) { cancelRequested = true; return false; }
            return !dirty || await ConfirmAsync("Discard unsaved marks?", "Save your review from Keepers to resume later.", "Discard");
        };
    }

    private static Grid GalleryWithHint(GridView grid, TextBlock hint)
    {
        hint.HorizontalAlignment = HorizontalAlignment.Center;
        hint.VerticalAlignment = VerticalAlignment.Center;
        return new Grid { Children = { grid, hint } };
    }

    private FrameworkElement Pager(bool kept)
    {
        Button Step(string text, int delta) => ButtonFor(text, async () =>
        {
            if (kept) keptPage += delta;
            else gridPage += delta;
            await FillGridAsync(kept);
        });
        var label = kept ? keeperCount : count;
        label.VerticalAlignment = VerticalAlignment.Center;
        return Row(Step("Previous", -1), label, Step("Next", 1));
    }

    private async Task AddFilesAsync()
    {
        var picker = new FileOpenPicker();
        WinRT.Interop.InitializeWithWindow.Initialize(picker, Hwnd);
        foreach (var ext in new[] { ".jpg", ".jpeg", ".jfif", ".png", ".bmp", ".gif", ".webp", ".tif", ".tiff" }) picker.FileTypeFilter.Add(ext);
        var paths = (await picker.PickMultipleFilesAsync()).Select(file => file.Path).ToArray();
        if (paths.Length > 0) await ImportAsync(paths);
    }

    private async Task ImportAsync(string[] paths)
    {
        if (paths.Length is < 1 or > 2000 || paths.Any(p => !OnLocalDrive(p)))
            throw new InvalidOperationException("Choose up to 2,000 local photos or folders.");
        if (paths.Length == 1 && Path.GetExtension(paths[0]).Equals(".json", StringComparison.OrdinalIgnoreCase))
        {
            await RestoreAsync(paths[0]);
            return;
        }
        bool recurse = recursive.IsChecked == true;
        if (paths.Any(Directory.Exists) && !await ConfirmAsync("Read the selected folders?",
            $"{(recurse ? "Include subfolders" : "Only the selected folders")} · Up to 2,000 photos. Unreadable files inside a folder are listed in Activity.", "Import")) return;
        await UpdateAsync(new { op = "import", paths, recursive = recurse, mode = mode.SelectedIndex }, true);
    }

    private async Task UpdateAsync(object command, bool report = false)
    {
        var result = await CallAsync(command);
        while (result.GetProperty("running").GetBoolean())
        {
            foreach (var (_, status, stop) in indicators)
            {
                status.Text = cancelRequested ? "Stopping after the current file…" : result.GetProperty("summary").GetString() ?? "Working…";
                stop.Visibility = ShowIf(!cancelRequested);
            }
            await Task.Delay(160);
            result = await CallAsync(new { op = cancelRequested ? "cancel" : "poll" });
        }
        int previous = photos.Length;
        photos = result.GetProperty("photos").Deserialize<Photo[]>(json) ?? [];
        if (photos.Length > previous)
        {
            gridPage = 0;
            search.Text = "";
            filter.SelectedIndex = 0;
            if (page != 0) GoTo(0);
        }
        if (result.TryGetProperty("focus", out var focus)) current = focus.GetInt32();
        if (!photos.Any(p => p.Id == current)) current = photos.FirstOrDefault()?.Id ?? -1;
        dirty = result.GetProperty("dirty").GetBoolean();
        foreach (var button in undoButtons) button.IsEnabled = result.GetProperty("undo").GetBoolean();
        string summary = result.GetProperty("summary").GetString() ?? "";
        int failed = result.GetProperty("failed").GetInt32();
        int pending = photos.Count(p => p.Pick == "Unmarked");
        var kept = photos.Where(p => p.Pick == "Keep").ToArray();
        keepTotal.Text = $"{kept.Length} kept · {kept.Sum(p => p.Bytes) / 1048576d:N2} MiB";
        tableStatus.Text = $"{photos.Length} photos · {result.GetProperty("stacks")} stacks · {kept.Length} kept · {pending} unmarked";
        reviewProgress.Value = photos.Length == 0 ? 0 : (photos.Length - pending) * 100d / photos.Length;
        activity.Text = summary.Length == 0 ? "Nothing imported yet." : summary;
        issueCount.Text = failed == 0 ? "No issues reported." : $"{failed} issues · first {result.GetProperty("issues").GetArrayLength()} shown";
        issues.Text = string.Join("\n", result.GetProperty("issues").EnumerateArray().Select(v => v.GetString()));
        if (report && summary.Length > 0)
            Notify(failed == 0 ? summary : $"{summary} · {failed} issues. See Activity for details.",
                failed > 0 ? InfoBarSeverity.Warning : cancelRequested ? InfoBarSeverity.Informational : InfoBarSeverity.Success);
        await RefreshAsync();
    }

    private async Task RefreshAsync()
    {
        int requested;
        do
        {
            pendingRefresh = false;
            requested = page;
            if (page == 1) await CompareAsync();
            else if (page is 0 or 2) await FillGridAsync(page == 2);
        } while (requested != page);
    }

    private Task FilterAsync()
    {
        searchDelay.Stop();
        gridPage = 0;
        return FillGridAsync(false);
    }

    private Photo[] VisiblePhotos()
    {
        var query = search.Text.Trim();
        var items = photos.Where(p => p.Path.Contains(query, StringComparison.OrdinalIgnoreCase) && (filter.SelectedIndex switch
        {
            1 => p.Count > 1,
            2 => p.Exact > 1,
            3 => p.Soft,
            >= 4 => p.Pick == (string)filter.SelectedItem,
            _ => true
        }));
        return (sort.SelectedIndex switch
        {
            1 => items.OrderByDescending(p => p.Score),
            2 => items.OrderBy(p => p.Focus),
            3 => items.OrderBy(p => p.Name, StringComparer.CurrentCultureIgnoreCase),
            _ => items
        }).ToArray();
    }

    private static async Task<BitmapImage> BitmapAsync(JsonElement item)
    {
        using var stream = new InMemoryRandomAccessStream();
        using (var writer = new DataWriter(stream))
        {
            writer.WriteBytes(item.GetProperty("image").GetBytesFromBase64());
            await writer.StoreAsync();
            writer.DetachStream();
        }
        stream.Seek(0);
        var source = new BitmapImage();
        await source.SetSourceAsync(stream);
        return source;
    }

    private async Task FillGridAsync(bool kept)
    {
        int revision = ++gridRevision;
        var grid = kept ? keepers : gallery;
        var hint = kept ? noKeepers : empty;
        var items = kept ? photos.Where(p => p.Pick == "Keep").ToArray() : VisiblePhotos();
        int pages = Math.Max(1, (items.Length + PageSize - 1) / PageSize);
        int index = Math.Clamp(kept ? keptPage : gridPage, 0, pages - 1);
        if (kept) keptPage = index;
        else gridPage = index;
        int totalKept = photos.Count(p => p.Pick == "Keep");
        string note = dirty ? " · Unsaved marks" : "";
        (kept ? keeperCount : count).Text = $"Page {index + 1} of {pages}  ·  {items.Length} shown  ·  {totalKept} kept{note}";
        if (!kept) hint.Text = photos.Length > 0 ? "No matches. Change your search or filter." :
            "Drop photos or folders here, or choose Add photos. Originals stay in place.";
        grid.Items.Clear();
        hint.Visibility = ShowIf(items.Length == 0);
        if (items.Length == 0) return;
        var visible = items.Skip(index * PageSize).Take(PageSize).ToArray();
        var thumbs = await CallAsync(new { op = "thumbnails", ids = visible.Select(p => p.Id).ToArray() });
        for (int i = 0; i < visible.Length; i++)
        {
            if (revision != gridRevision || hostClosing) return;
            var photo = visible[i];
            var image = new Image { Height = 116, Stretch = Stretch.Uniform, Source = await BitmapAsync(thumbs[i]) };
            if (revision != gridRevision || hostClosing) return;
            var tags = photo.Soft ? " · Soft" : "";
            if (photo.Exact > 1) tags += $" · {photo.Exact} exact";
            string dimensions = $"{photo.Width} × {photo.Height}";
            if (kept) dimensions += $" · {photo.Bytes / 1024d:N0} KB";
            var tile = Card(new StackPanel { Spacing = 5, Children =
            {
                image, Label(photo.Name), Caption($"Stack {photo.Stack} · {photo.Rank}/{photo.Count} · {photo.Score} pts"),
                Caption(dimensions), Caption(photo.Pick + tags)
            }});
            tile.Width = 196;
            tile.Tag = photo.Id;
            tile.Padding = new Thickness(10);
            if (current == photo.Id) tile.BorderThickness = new Thickness(3);
            AutomationProperties.SetName(tile, $"{photo.Name}, {photo.Pick}{tags}, {dimensions}, score {photo.Score}. Compare");
            ToolTipService.SetToolTip(tile, $"{photo.Path}\n{photo.Pick}{tags} · Right-click to mark or pin.");
            tile.ContextFlyout = PhotoCommands(photo.Id);
            grid.Items.Add(tile);
        }
    }

    private sealed class PhotoPane
    {
        public Image Image { get; } = new() { Stretch = Stretch.Uniform };
        public ScrollViewer View { get; } = new() { ZoomMode = ZoomMode.Enabled, MinZoomFactor = 1, MaxZoomFactor = 10,
            HorizontalScrollMode = ScrollMode.Enabled, HorizontalScrollBarVisibility = ScrollBarVisibility.Auto };
        public TextBlock Title { get; } = Label("");
        public TextBlock Hint { get; } = Wrapped("");
        public TextBlock Detail { get; } = Wrapped("");
        public Border Body { get; }
        public int? Loaded { get; set; }

        public PhotoPane(string name)
        {
            AutomationProperties.SetName(Image, name);
            View.Content = Image;
            View.SizeChanged += (_, _) => { Image.Width = View.ActualWidth; Image.Height = View.ActualHeight; };
            Hint.VerticalAlignment = VerticalAlignment.Center;
            Body = Card(Stack(Title, new Grid { Children = { View, Hint } }, Detail));
        }
    }

    private void BuildCompare()
    {
        foreach (var (caption, pick) in new[] { ("Keep", "Keep"), ("Pass", "Pass"), ("Clear", "Unmarked") })
        {
            var button = new Button { Content = caption };
            if (pick == "Keep") button.Style = StyleFor("AccentButtonStyle");
            button.Click += async (_, _) => await GuardAsync(() => RunAsync(() => DecideAsync(pick)));
            markButtons.Add(button);
        }
        pin.Click += async (_, _) => await GuardAsync(() => RunAsync(TogglePinAsync));
        swap.Click += async (_, _) => await GuardAsync(() => RunAsync(ReviewReferenceAsync));
        void Sync(ScrollViewer origin, ScrollViewer other)
        {
            if (refreshing || other.ActualWidth <= 0) return;
            if (Math.Abs(zoomLevel.Value - origin.ZoomFactor) > .01) zoomLevel.Value = origin.ZoomFactor;
            if (Math.Abs(origin.HorizontalOffset - other.HorizontalOffset) < 1 &&
                Math.Abs(origin.VerticalOffset - other.VerticalOffset) < 1 &&
                Math.Abs(origin.ZoomFactor - other.ZoomFactor) < .001) return;
            other.ChangeView(origin.HorizontalOffset, origin.VerticalOffset, origin.ZoomFactor, true);
        }
        left.View.ViewChanged += (_, _) => Sync(left.View, right.View);
        right.View.ViewChanged += (_, _) => Sync(right.View, left.View);
        foreach (var pane in new[] { left, right }) WireImage(pane);
        var zoom = new Button { Content = "Fit" };
        zoom.Click += (_, _) => left.View.ChangeView(0, 0, 1);
        AutomationProperties.SetName(zoomLevel, "Linked image zoom");
        zoomLevel.ValueChanged += (_, _) =>
        {
            if (!refreshing && Math.Abs(zoomLevel.Value - left.View.ZoomFactor) > .01)
                ZoomComparison((float)zoomLevel.Value);
        };
        var previousStack = IconButton("\uE74A", "Previous stack (Up)");
        var nextStack = IconButton("\uE74B", "Next stack (Down)");
        previousStack.Click += async (_, _) => await GuardAsync(() => RunAsync(() => MoveStackAsync(-1)));
        nextStack.Click += async (_, _) => await GuardAsync(() => RunAsync(() => MoveStackAsync(1)));
        var previous = ButtonFor("Previous", () => MoveAsync(-1));
        var next = ButtonFor("Next", () => MoveAsync(1));
        var top = Row(previous, position, next);
        var lower = Row(Bar(markButtons[0], markButtons[1], markButtons[2], UndoButton(), advance), Caption(""), Bar(pin, swap));
        film.Content = strip;
        AutomationProperties.SetName(film, "Browse all frames in stack order");
        film.ViewChanged += async (_, args) =>
        {
            if (!args.IsIntermediate && !busy && !refreshing && page == 1)
                await GuardAsync(() => FillStripAsync(false));
        };
        var bottom = new StackPanel { Spacing = 6, Children = { film, lower } };
        comparison = Split(left.Body, right.Body);
        Page(1, "Compare", "\uE7F4", Stack(top, comparison, bottom), Bar(previousStack, nextStack, zoom, zoomLevel, ActionButton("Light table", () =>
        {
            GoTo(0);
            return Task.CompletedTask;
        })));
    }

    private async Task MoveAsync(int delta)
    {
        if (photos.Length == 0) return;
        var index = Array.FindIndex(photos, p => p.Id == current);
        current = photos[Math.Clamp(index + delta, 0, photos.Length - 1)].Id;
        await CompareAsync();
    }

    private async Task ShowPhotoAsync(PhotoPane pane, Photo? photo, string prefix)
    {
        if (photo == null)
        {
            pane.Image.Source = null;
            pane.Title.Text = prefix;
            pane.Detail.Text = "";
            pane.Hint.Text = photos.Length == 0 ? "Add photos in Light table." : "No other frame in this stack. Pin A and browse to compare across stacks.";
            pane.Loaded = null;
            return;
        }
        pane.Title.Text = $"{prefix} · {photo.Name} · {photo.Pick}";
        ToolTipService.SetToolTip(pane.Title, photo.Path);
        pane.Detail.Text = $"{photo.Width} × {photo.Height}  ·  {photo.Score}/100  ·  {photo.Bytes / 1024d:N0} KB\n" +
            $"Focus {photo.Focus:F1}{(photo.Soft ? " (soft)" : "")}  ·  Contrast {photo.Contrast:F1}  ·  Clipped {photo.Clipped:P1}";
        if (pane.Loaded == photo.Id) return;
        pane.Loaded = null;
        pane.Image.Source = null;
        pane.Hint.Text = "Loading verified preview…";
        try
        {
            pane.Image.Source = await BitmapAsync(await CallAsync(new { op = "preview", id = photo.Id }));
            pane.Hint.Text = "";
            pane.Loaded = photo.Id;
        }
        catch (PreviewException error)
        {
            pane.Hint.Text = error.Message;
            previewErrors[photo.Id] = $"{photo.Name}: {error.Message}";
            previewIssues.Text = string.Join("\n", previewErrors.Values);
        }
    }

    private async Task CompareAsync()
    {
        var a = photos.FirstOrDefault(p => p.Id == current);
        var b = pinned.HasValue && pinned != current ? photos.FirstOrDefault(p => p.Id == pinned) :
            photos.FirstOrDefault(p => p.Stack == a?.Stack && p.Id != current);
        reference = b?.Id;
        right.Body.Visibility = ShowIf(b != null);
        if (comparison != null) comparison.ColumnDefinitions[1].Width = b == null ? new GridLength(0) : new GridLength(1, GridUnitType.Star);
        position.Text = a == null ? "Select a photo in Light table." :
            $"Stack {a.Stack} of {photos[^1].Stack} · Frame {a.Rank} of {a.Count} · {a.Exact} exact {(a.Exact == 1 ? "file" : "files")}";
        refreshing = true;
        try
        {
            double x = left.View.HorizontalOffset, y = left.View.VerticalOffset;
            float zoom = left.View.ZoomFactor;
            await ShowPhotoAsync(left, a, "A");
            await ShowPhotoAsync(right, b, pinned == b?.Id && b != null ? "B · Pinned" : "B");
            left.View.ChangeView(x, y, zoom, true);
            right.View.ChangeView(x, y, zoom, true);
            zoomLevel.Value = zoom;
            await FillStripAsync();
        }
        finally { refreshing = false; }
        pin.IsEnabled = photos.Length > 1;
        pin.Content = pinned.HasValue ? "Unpin" : "Pin A";
        swap.IsEnabled = b != null;
        foreach (var button in markButtons) button.IsEnabled = left.Loaded.HasValue;
    }

    private void BuildKeepers()
    {
        var suggest = ButtonFor("Pick top scores", async () =>
        {
            if (!await ConfirmAsync("Suggest keepers?", "Keep the top score in each completely unmarked stack. Check each suggestion before copying.", "Suggest")) return;
            await UpdateAsync(new { op = "suggest", singles = singles.IsChecked == true }, true);
        });
        var save = ButtonFor("Save review", async () =>
        {
            if (!await ConfirmAsync("Save your review?", "Photo review.json includes full source paths, marks and file fingerprints.", "Choose folder")) return;
            if (await OpenFolderAsync() is string folder) await UpdateAsync(new { op = "save", folder }, true);
        });
        var restore = ButtonFor("Restore", async () =>
        {
            if (await OpenFileAsync(".json") is not string path) return;
            await RestoreAsync(path);
        });
        var rail = new StackPanel { Spacing = 10, Children = {
            Heading("Suggestions"), singles, Bar(suggest, UndoButton()),
            ButtonFor("Clear marks", async () =>
            {
                if (await ConfirmAsync("Clear all marks?", "Remove Keep and Pass marks from the whole table. You can undo this change.", "Clear marks"))
                    await UpdateAsync(new { op = "clear_marks" });
            }),
            Caption("Focus below 6 is flagged, not rejected."),
            Heading("Export"), Wrapped("Copies retain original metadata, including location. Sheets include file names. Existing files get a numbered suffix."),
            ButtonFor("Copy verified originals", () => ExportAsync(false), true),
            columns, ButtonFor("Make JPEG sheets", () => ExportAsync(true)),
            Wrapped("Five rows per sheet. Check Activity after copying or exporting.")
        }};
        var board = Stack(keepTotal, GalleryWithHint(keepers, noKeepers), Pager(true));
        Page(2, "Keepers", "\uE734", Split(board, new ScrollViewer { Content = Card(rail) }, 270), Bar(save, restore));
    }

    private async Task ExportAsync(bool sheets)
    {
        int total = photos.Count(p => p.Pick == "Keep");
        if (total == 0) { Notify("Mark some frames Keep first."); return; }
        if (await OpenFolderAsync() is not string folder) return;
        string detail = sheets ? "Sheets include the file names." : "Copies include all source metadata, possibly location.";
        if (!await ConfirmAsync($"Export {total} keepers?", $"{detail}\n\nDestination: {folder}", "Export")) return;
        await UpdateAsync(new { op = "export", folder, columns = sheets ? columns.SelectedIndex + 2 : (int?)null }, true);
    }
}
