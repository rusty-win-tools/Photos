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
    private readonly PageRange range = new(), keptRange = new();
    private readonly TextBlock activity = Wrapped("");
    private readonly TextBlock issues = Wrapped("");
    private readonly Border empty = new(), noKeepers = new();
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
    private readonly Grid compareBody = new();
    private readonly Border compareEmpty = new();
    private readonly JsonSerializerOptions json = new() { PropertyNameCaseInsensitive = true };
    private Photo[] photos = [];
    private int current = -1, page, gridPage, keptPage;
    private int gridRevision;
    private int? pinned, reference;
    private bool busy, cancelRequested, dirty, refreshing, pendingRefresh;

    private static ComboBox Menu(string name, int selected, params string[] options)
    {
        var result = new ComboBox { ItemsSource = options, SelectedIndex = selected, MinWidth = 0,
            HorizontalAlignment = HorizontalAlignment.Stretch };
        AutomationProperties.SetName(result, name);
        ToolTipService.SetToolTip(result, name);
        return result;
    }

    private static GridView Tiles()
    {
        var grid = new GridView
        {
            IsItemClickEnabled = true, SelectionMode = ListViewSelectionMode.None,
            IsSwipeEnabled = false, Padding = new Thickness(0, 2, 4, 2),
            ItemContainerStyle = new Style(typeof(GridViewItem))
            {
                Setters =
                {
                    new Setter(Control.HorizontalContentAlignmentProperty, HorizontalAlignment.Stretch),
                    new Setter(FrameworkElement.MarginProperty, new Thickness(0, 0, 8, 8))
                }
            }
        };
        void FitTiles()
        {
            if (grid.ItemsPanelRoot is not ItemsWrapGrid panel || grid.ActualWidth <= 16) return;
            double available = grid.ActualWidth - 16;
            int across = Math.Max(1, (int)(available / 194));
            panel.ItemWidth = Math.Floor(available / across);
        }
        grid.Loaded += (_, _) => FitTiles();
        grid.SizeChanged += (_, _) => FitTiles();
        return grid;
    }

    private static TextBlock Wrapped(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap };

    private static StackPanel Field(string title, FrameworkElement input)
    {
        return new StackPanel { Spacing = 4, Children = { Caption(title), input } };
    }

    private static Grid Stack(FrameworkElement top, FrameworkElement body, FrameworkElement bottom)
    {
        var grid = new Grid { RowSpacing = 8 };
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

    private static Grid Split(FrameworkElement first, FrameworkElement second, bool inspector = false)
    {
        var layout = new Grid();
        layout.ColumnDefinitions.Add(new ColumnDefinition());
        layout.ColumnDefinitions.Add(new ColumnDefinition());
        layout.RowDefinitions.Add(new RowDefinition());
        layout.RowDefinitions.Add(new RowDefinition());
        layout.Children.Add(first);
        layout.Children.Add(second);
        void Fit()
        {
            bool show = second.Visibility == Visibility.Visible;
            bool stack = show && layout.ActualWidth < 660 && (inspector || layout.ActualHeight > layout.ActualWidth);
            layout.ColumnSpacing = show && !stack ? 12 : 0;
            layout.RowSpacing = stack ? 12 : 0;
            Grid.SetColumn(second, stack ? 0 : 1);
            Grid.SetRow(second, stack ? 1 : 0);
            layout.ColumnDefinitions[1].Width = !show || stack ? new GridLength(0) :
                inspector ? new GridLength(Math.Clamp(layout.ActualWidth * .3, 268, 320)) : new GridLength(1, GridUnitType.Star);
            layout.RowDefinitions[1].Height = stack ? new GridLength(inspector ? .65 : 1, GridUnitType.Star) : new GridLength(0);
        }
        Fit();
        second.RegisterPropertyChangedCallback(UIElement.VisibilityProperty, (_, _) => Fit());
        layout.SizeChanged += (_, _) => Fit();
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
        ToolTipService.SetToolTip(search, "Find by file name or path (Ctrl+F)");
        var choices = RustyUi.Cells((Field("Similarity", mode), 1), (Field("Filter", filter), 1.18), (Field("Sort by", sort), 1));
        var find = IconButton("\uE721", "Find photos (Enter)");
        find.Click += async (_, _) => await GuardAsync(() => RunAsync(FilterAsync));
        var lookup = Row(find, search, ButtonFor("Show all", ShowAllAsync));
        var toolbar = RustyUi.Pair(choices, Field("File or path", lookup), 748, 1.25);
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
        tableStatus.VerticalAlignment = VerticalAlignment.Center;
        var progress = RustyUi.Cells((tableStatus, 2.5), (reviewProgress, 1));
        var filters = Card(new StackPanel { Spacing = 8, Children = { toolbar, progress } });
        filters.Padding = new Thickness(12, 8, 12, 8);
        var table = Stack(filters, GalleryWithHint(gallery, empty), Pager(false));
        var files = ButtonFor("Add photos", AddFilesAsync, true);
        var folder = ButtonFor("Add folder", AddFolderAsync);
        ToolTipService.SetToolTip(files, "Add photos (Ctrl+O)");
        ToolTipService.SetToolTip(folder, "Add a folder (Ctrl+Shift+O)");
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
        Page(0, "Light table", "\uE91B", table, RustyUi.Toolbar(reset, recursive, folder, files));
        BuildCompare();
        BuildKeepers();
        BuildActivity();
        CanClosePreviewAsync = async () =>
        {
            if (busy) { cancelRequested = true; return false; }
            return !dirty || await ConfirmAsync("Discard unsaved marks?", "Save your review from Keepers to resume later.", "Discard");
        };
    }

    private static Grid GalleryWithHint(GridView grid, Border hint)
    {
        hint.MaxWidth = 470;
        hint.HorizontalAlignment = HorizontalAlignment.Center;
        hint.VerticalAlignment = VerticalAlignment.Center;
        return new Grid { Children = { grid, hint } };
    }

    private sealed class PageRange
    {
        public readonly Button Back = IconButton("\uE76B", "Previous page");
        public readonly Button Next = IconButton("\uE76C", "Next page");
        public readonly TextBlock Label = Caption("");

        public void Show(int index, int pages, int total, bool dirty)
        {
            Back.IsEnabled = index > 0;
            Next.IsEnabled = index + 1 < pages;
            Back.Visibility = Next.Visibility = ShowIf(pages > 1);
            int start = index * PageSize;
            Label.Text = pages > 1 ? $"Page {index + 1} of {pages}  ·  {start + 1}–{Math.Min(total, start + PageSize)} of {total}" :
                total == 0 ? "" : total == 1 ? "1 photo shown" : $"{total} photos shown";
            if (dirty) Label.Text += (total > 0 ? "  ·  " : "") + "Unsaved marks";
            Label.Visibility = ShowIf(dirty || total > 0);
        }
    }

    private FrameworkElement Pager(bool kept)
    {
        var controls = kept ? keptRange : range;
        Task Step(int delta) => GuardAsync(() => RunAsync(async () =>
        {
            if (kept) keptPage += delta;
            else gridPage += delta;
            await FillGridAsync(kept);
        }));
        controls.Back.Click += async (_, _) => await Step(-1);
        controls.Next.Click += async (_, _) => await Step(1);
        controls.Label.VerticalAlignment = VerticalAlignment.Center;
        controls.Label.TextAlignment = TextAlignment.Center;
        return Row(controls.Back, controls.Label, controls.Next);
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
        tableStatus.Text = photos.Length == 0 ? "Add photos to start a review." :
            $"{photos.Length} photos · {result.GetProperty("stacks")} stacks · {kept.Length} kept · {pending} unmarked";
        ToolTipService.SetToolTip(tableStatus, tableStatus.Text);
        reviewProgress.Value = photos.Length == 0 ? 0 : (photos.Length - pending) * 100d / photos.Length;
        reviewProgress.Visibility = ShowIf(photos.Length > 0);
        ToolTipService.SetToolTip(reviewProgress, $"{photos.Length - pending} of {photos.Length} marked");
        activity.Text = summary.Length == 0 ? "Nothing imported yet." : summary;
        issueCount.Text = failed == 0 ? "No issues reported." : $"{failed} issues · first {result.GetProperty("issues").GetArrayLength()} shown";
        issues.Text = string.Join("\n", result.GetProperty("issues").EnumerateArray().Select(v => v.GetString()));
        issues.Visibility = ShowIf(issues.Text.Length > 0);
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
        (kept ? keptRange : range).Show(index, pages, items.Length, dirty);
        grid.Items.Clear();
        hint.Visibility = ShowIf(items.Length == 0);
        if (items.Length == 0)
        {
            hint.Child = kept ? RustyUi.Empty("\uE734", "No keepers yet",
                "Mark a frame Keep in Compare, or pick top scores and review the suggestions here.") :
                photos.Length > 0 ? RustyUi.Empty("\uE721", "No matching photos",
                    "Change the filter or choose Show all to clear your search.") :
                RustyUi.Empty("\uE91B", "Start a light table",
                    "Drop local photos or folders here. Open a frame to compare it with its stack. Originals stay in place.");
            return;
        }
        var visible = items.Skip(index * PageSize).Take(PageSize).ToArray();
        var thumbs = await CallAsync(new { op = "thumbnails", ids = visible.Select(p => p.Id).ToArray() });
        for (int i = 0; i < visible.Length; i++)
        {
            if (revision != gridRevision || hostClosing) return;
            var photo = visible[i];
            var image = new Image { Height = 132, Stretch = Stretch.Uniform, Source = await BitmapAsync(thumbs[i]) };
            if (revision != gridRevision || hostClosing) return;
            var tags = photo.Soft ? " · Soft" : "";
            if (photo.Exact > 1) tags += $" · {photo.Exact} exact";
            string dimensions = $"{photo.Width} × {photo.Height}";
            if (kept) dimensions += $" · {photo.Bytes / 1024d:N0} KB";
            var preview = RustyUi.Inset(image);
            preview.Padding = new Thickness(0);
            var details = RustyUi.Cells((RustyUi.Cell($"Stack {photo.Stack} · {photo.Rank}/{photo.Count}", muted: true), 2),
                (RustyUi.Cell($"{photo.Score} pts", true), 1));
            var pick = photo.Id == pinned ? $"Pinned · {photo.Pick}" : photo.Pick;
            var tile = Card(new StackPanel { Spacing = 4, Children =
            {
                preview, RustyUi.Cell(photo.Name), details, RustyUi.Cell(dimensions, muted: true),
                RustyUi.Cell(pick + tags, muted: photo.Pick == "Unmarked" && photo.Id != pinned)
            }});
            tile.Tag = photo.Id;
            tile.Padding = new Thickness(current == photo.Id ? 6 : 8);
            if (current == photo.Id) tile.BorderThickness = new Thickness(3);
            AutomationProperties.SetName(tile, $"{photo.Name}, {pick}{tags}, {dimensions}, stack {photo.Stack}, score {photo.Score}. Compare");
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
        public TextBlock Hint { get; } = Wrapped("");
        public Border Body { get; }
        public int? Loaded { get; set; }
        private readonly Border role = new(), detail = new();
        private readonly TextBlock title = Label(""), mark = Caption("");
        private readonly Button inspect = IconButton("\uE946", "Photo dimensions and scores");
        private Photo? metadata;

        public PhotoPane(string name)
        {
            AutomationProperties.SetName(Image, name);
            AutomationProperties.SetName(View, name + ", linked zoom");
            View.Content = Image;
            View.SizeChanged += (_, _) => { Image.Width = View.ActualWidth; Image.Height = View.ActualHeight; };
            Hint.VerticalAlignment = VerticalAlignment.Center;
            Hint.HorizontalAlignment = HorizontalAlignment.Center;
            Hint.Margin = new Thickness(12);
            Hint.IsHitTestVisible = false;
            mark.VerticalAlignment = VerticalAlignment.Center;
            var heading = Row(role, title, new StackPanel { Orientation = Orientation.Horizontal, Spacing = 4, Children = { mark, inspect } });
            var board = RustyUi.Inset(new Grid { Children = { View, Hint } });
            board.Padding = new Thickness(0);
            Body = Card(Stack(heading, board, detail));
            Body.Padding = new Thickness(10);
            Body.SizeChanged += (_, _) => Fit();
            var flyout = new Flyout();
            flyout.Opening += (_, _) =>
            {
                if (metadata != null) flyout.Content = Readings(metadata);
            };
            inspect.Flyout = flyout;
        }

        private static StackPanel Readings(Photo photo)
        {
            Grid Values(string focus, string contrast, string clipped, bool header) => RustyUi.Cells(
                (RustyUi.Cell(focus, true, header), 1.2), (RustyUi.Cell(contrast, true, header), 1),
                (RustyUi.Cell(clipped, true, header), 1));
            var rows = new StackPanel { Spacing = 3, Children =
            {
                RustyUi.Cells((RustyUi.Cell($"{photo.Width} × {photo.Height}", true), 1.5),
                    (RustyUi.Cell($"{photo.Bytes / 1024d:N0} KB", true), 1.25), (RustyUi.Cell($"{photo.Score}/100", true), 1)),
                Values(photo.Soft ? "Focus · soft" : "Focus", "Contrast", "Clipped", true),
                Values($"{photo.Focus:F1}", $"{photo.Contrast:F1}", $"{photo.Clipped:P1}", false)
            }};
            AutomationProperties.SetName(rows, $"{photo.Width} by {photo.Height}, score {photo.Score} of 100, " +
                $"focus {photo.Focus:F1}, contrast {photo.Contrast:F1}, clipped {photo.Clipped:P1}");
            return rows;
        }

        private void Fit()
        {
            bool compact = Body.ActualHeight < 290 || Body.ActualWidth < 310;
            detail.Visibility = ShowIf(metadata != null && !compact);
            inspect.Visibility = ShowIf(metadata != null && compact);
        }

        public void Describe(Photo? photo, string prefix)
        {
            metadata = photo;
            role.Child = RustyUi.Badge(prefix);
            title.Text = photo?.Name ?? "";
            ToolTipService.SetToolTip(title, photo?.Path);
            mark.Text = photo?.Pick ?? "";
            detail.Child = photo == null ? null : Readings(photo);
            Fit();
        }
    }

    private void BuildCompare()
    {
        foreach (var (caption, pick, key) in new[] { ("Keep", "Keep", "K"), ("Pass", "Pass", "X"), ("Clear", "Unmarked", "U") })
        {
            var button = new Button { Content = caption };
            ToolTipService.SetToolTip(button, $"{caption} ({key})");
            if (pick == "Keep") button.Style = StyleFor("AccentButtonStyle");
            button.Click += async (_, _) => await GuardAsync(() => RunAsync(() => DecideAsync(pick)));
            markButtons.Add(button);
        }
        pin.Click += async (_, _) => await GuardAsync(() => RunAsync(TogglePinAsync));
        swap.Click += async (_, _) => await GuardAsync(() => RunAsync(ReviewReferenceAsync));
        ToolTipService.SetToolTip(pin, "Pin or release a reference (P)");
        ToolTipService.SetToolTip(swap, "Make the reference the current photo");
        ToolTipService.SetToolTip(advance, "Advance to the next photo after Keep or Pass");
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
        var previous = IconButton("\uE76B", "Previous photo (Left)");
        var next = IconButton("\uE76C", "Next photo (Right)");
        previous.Click += async (_, _) => await GuardAsync(() => RunAsync(() => MoveAsync(-1)));
        next.Click += async (_, _) => await GuardAsync(() => RunAsync(() => MoveAsync(1)));
        position.TextAlignment = TextAlignment.Center;
        var top = Row(previous, position, next);
        var lower = RustyUi.Toolbar(markButtons[0], markButtons[1], markButtons[2], UndoButton(), advance, pin, swap);
        film.Content = strip;
        AutomationProperties.SetName(film, "Browse all frames in stack order");
        film.ViewChanged += async (_, args) =>
        {
            if (!args.IsIntermediate && !busy && !refreshing && page == 1)
                await GuardAsync(() => FillStripAsync(false));
        };
        var bottom = new StackPanel { Spacing = 6, Children = { film, lower } };
        compareBody.Children.Add(Stack(top, Split(left.Body, right.Body), bottom));
        compareEmpty.Child = RustyUi.Empty("\uE7F4", "Choose a photo to compare",
            "Drop photos here or open a frame in Light table. Pin a reference with P and zoom both images with Z.");
        compareEmpty.MaxWidth = 480;
        compareEmpty.VerticalAlignment = VerticalAlignment.Center;
        Page(1, "Compare", "\uE7F4", new Grid { Children = { compareBody, compareEmpty } },
            RustyUi.Toolbar(previousStack, nextStack, zoom, zoomLevel, ActionButton("Light table", () =>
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
        pane.Describe(photo, prefix);
        if (photo == null)
        {
            pane.Image.Source = null;
            pane.Hint.Text = photos.Length == 0 ? "Add photos in Light table." : "No other frame in this stack. Pin A and browse to compare across stacks.";
            pane.Loaded = null;
            return;
        }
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
        compareBody.Visibility = ShowIf(a != null);
        compareEmpty.Visibility = ShowIf(a == null);
        right.Body.Visibility = ShowIf(b != null);
        position.Text = a == null ? "Select a photo in Light table." :
            $"Stack {a.Stack} of {photos[^1].Stack} · Frame {a.Rank} of {a.Count} · {a.Exact} exact {(a.Exact == 1 ? "file" : "files")}";
        ToolTipService.SetToolTip(position, position.Text);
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
        var clear = ButtonFor("Clear marks", async () =>
        {
            if (await ConfirmAsync("Clear all marks?", "Remove Keep and Pass marks from the whole table. You can undo this change.", "Clear marks"))
                await UpdateAsync(new { op = "clear_marks" });
        });
        var suggestions = Card(new StackPanel { Spacing = 8, Children =
        {
            Heading("Suggestions"), Wrapped("Pick one frame in each unmarked stack. A focus score below 6 is a flag, not a rejection."),
            singles, suggest, RustyUi.Toolbar(UndoButton(), clear)
        }});
        var export = Card(new StackPanel { Spacing = 8, Children =
        {
            Heading("Export"), Wrapped("Copies retain original metadata, including location."),
            ButtonFor("Copy verified originals", () => ExportAsync(false), true),
            Field("Contact sheet", columns), ButtonFor("Make JPEG sheets", () => ExportAsync(true)),
            Wrapped("Sheets include file names and five rows each. Existing files get a numbered suffix. Check Activity for results.")
        }});
        var rail = new ScrollViewer { Padding = new Thickness(0, 0, 6, 0),
            Content = new StackPanel { Spacing = 12, Children = { suggestions, export } } };
        var board = Stack(keepTotal, GalleryWithHint(keepers, noKeepers), Pager(true));
        Page(2, "Keepers", "\uE734", Split(board, rail, inspector: true), RustyUi.Toolbar(save, restore));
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
