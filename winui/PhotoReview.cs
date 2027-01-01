using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.System;
using Windows.UI.Core;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly TextBlock tableStatus = Caption("Add photos to start a review.");
    private readonly TextBlock keepTotal = Label("No keepers yet");
    private readonly ProgressBar reviewProgress = new() { Visibility = Visibility.Collapsed, VerticalAlignment = VerticalAlignment.Center };
    private readonly TextBlock issueCount = Label("No issues reported.");
    private readonly Dictionary<int, string> previewErrors = [];
    private readonly TextBlock previewIssues = Wrapped("");
    private readonly CheckBox advance = new() { Content = "Advance", IsChecked = true };
    private readonly Slider zoomLevel = new() { Minimum = 1, Maximum = 10, Value = 1, StepFrequency = .1, Width = 126 };
    private readonly Canvas strip = new() { Height = 76, HorizontalAlignment = HorizontalAlignment.Left };
    private readonly ScrollViewer film = new()
    {
        HorizontalScrollBarVisibility = ScrollBarVisibility.Auto, HorizontalScrollMode = ScrollMode.Enabled,
        VerticalScrollMode = ScrollMode.Disabled, VerticalScrollBarVisibility = ScrollBarVisibility.Disabled
    };
    private int stripRevision, stripStart = -1;

    private static bool OnLocalDrive(string path) => path.Length >= 3 && char.IsAsciiLetter(path[0]) &&
        path[1] == ':' && path[2] == '\\' && !path.AsSpan(2).Contains(':') &&
        new DriveInfo(path[..3]).DriveType != DriveType.Network;

    private async Task AddFolderAsync()
    {
        if (await OpenFolderAsync() is string path) await ImportAsync([path]);
    }

    private async Task RestoreAsync(string path)
    {
        if (photos.Length == 0) { Notify("Add the original photos first, then restore your review in Keepers."); return; }
        if (await ConfirmAsync("Restore matching marks?", "This replaces marks only for matching paths and fingerprints in this table. You can undo.", "Restore"))
            await UpdateAsync(new { op = "restore", path }, true);
    }

    private Task ShowAllAsync()
    {
        filter.SelectedIndex = 0;
        search.Text = "";
        return FilterAsync();
    }

    private void ConnectReviewInput()
    {
        AutomationProperties.SetName(reviewProgress, "Percent of photos marked");
        Root.PreviewKeyDown += ReviewKey;
        PageSurface.AllowDrop = true;
        PageSurface.DragOver += (_, e) =>
        {
            e.AcceptedOperation = !busy && e.DataView.Contains(StandardDataFormats.StorageItems)
                ? DataPackageOperation.Copy : DataPackageOperation.None;
            e.Handled = true;
        };
        PageSurface.Drop += async (_, e) =>
        {
            e.Handled = true;
            if (busy || !e.DataView.Contains(StandardDataFormats.StorageItems)) return;
            var deferral = e.GetDeferral();
            try
            {
                await GuardAsync(() => RunAsync(async () =>
                {
                    var items = await e.DataView.GetStorageItemsAsync();
                    await ImportAsync(items.Select(item => item.Path).ToArray());
                }));
            }
            finally { deferral.Complete(); }
        };
    }

    private async void ReviewKey(object sender, KeyRoutedEventArgs e)
    {
        if (busy || hostClosing || hostDialog || hostCheckingClose) return;
        static bool Down(VirtualKey key) =>
            (InputKeyboardSource.GetKeyStateForCurrentThread(key) & CoreVirtualKeyStates.Down) != 0;
        if (Down(VirtualKey.Menu)) return;
        bool ctrl = Down(VirtualKey.Control), shift = Down(VirtualKey.Shift);
        Func<Task>? action = null;
        if (ctrl && e.Key == VirtualKey.O) action = shift ? AddFolderAsync : AddFilesAsync;
        else if (page == 0 && ctrl && !shift && e.Key == VirtualKey.F)
        {
            e.Handled = true;
            search.Focus(FocusState.Keyboard);
            search.SelectAll();
            return;
        }
        else if (page == 0 && e.Key == VirtualKey.Escape && ReferenceEquals(FocusManager.GetFocusedElement(Root.XamlRoot), search))
        {
            e.Handled = true;
            search.Text = "";
            await GuardAsync(FilterAsync);
            return;
        }
        else if (FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox or ComboBox or Slider) return;
        else if (ctrl && !shift && e.Key == VirtualKey.Z && undoButtons.Any(b => b.IsEnabled))
            action = () => UpdateAsync(new { op = "undo" });
        else if (!ctrl && !shift && page == 1 && current >= 0)
            action = e.Key switch
            {
                VirtualKey.Left => () => MoveAsync(-1),
                VirtualKey.Right => () => MoveAsync(1),
                VirtualKey.Up => () => MoveStackAsync(-1),
                VirtualKey.Down => () => MoveStackAsync(1),
                VirtualKey.K => () => DecideAsync("Keep"),
                VirtualKey.X => () => DecideAsync("Pass"),
                VirtualKey.U => () => DecideAsync("Unmarked"),
                VirtualKey.P when photos.Length > 1 => TogglePinAsync,
                VirtualKey.Z => () => { ToggleZoom(); return Task.CompletedTask; },
                _ => null
            };
        if (action == null) return;
        e.Handled = true;
        await GuardAsync(() => RunAsync(action));
    }

    private MenuFlyout PhotoCommands(int id)
    {
        var menu = new MenuFlyout();
        foreach (string pick in new[] { "Keep", "Pass", "Unmarked" })
        {
            var item = new MenuFlyoutItem { Text = pick == "Unmarked" ? "Clear mark" : pick };
            item.Click += async (_, _) => await GuardAsync(() => RunAsync(() => UpdateAsync(new { op = "mark", id, pick })));
            menu.Items.Add(item);
        }
        menu.Items.Add(new MenuFlyoutSeparator());
        var keep = new MenuFlyoutItem { Text = pinned == id ? "Unpin" : "Pin for comparison" };
        keep.Click += async (_, _) => await GuardAsync(() => RunAsync(async () =>
        {
            pinned = pinned == id ? null : id;
            await RefreshAsync();
            Notify(pinned == null ? "Pin removed." : "Pinned. Choose another frame to compare it.");
        }));
        menu.Items.Add(keep);
        return menu;
    }

    private Task MoveStackAsync(int delta)
    {
        if (photos.FirstOrDefault(p => p.Id == current) is not Photo photo) return Task.CompletedTask;
        int target = Math.Clamp(photo.Stack + delta, 1, photos[^1].Stack);
        current = photos.First(p => p.Stack == target).Id;
        return CompareAsync();
    }

    private async Task DecideAsync(string pick)
    {
        if (left.Loaded != current) return;
        int id = current;
        if (advance.IsChecked == true && pick != "Unmarked")
            current = photos[Math.Min(Array.FindIndex(photos, p => p.Id == id) + 1, photos.Length - 1)].Id;
        await UpdateAsync(new { op = "mark", id, pick });
    }

    private Task TogglePinAsync()
    {
        if (pinned != null) pinned = null;
        else
        {
            pinned = current;
            if (reference is int other) current = other;
            else return MoveAsync(current == photos[^1].Id ? -1 : 1);
        }
        return CompareAsync();
    }

    private Task ReviewReferenceAsync()
    {
        if (reference is not int other) return Task.CompletedTask;
        if (pinned == other) pinned = current;
        current = other;
        return CompareAsync();
    }

    private void ZoomComparison(float zoom)
    {
        var view = left.View;
        double scale = zoom / view.ZoomFactor;
        double x = (view.HorizontalOffset + view.ViewportWidth / 2) * scale - view.ViewportWidth / 2;
        double y = (view.VerticalOffset + view.ViewportHeight / 2) * scale - view.ViewportHeight / 2;
        view.ChangeView(Math.Max(0, x), Math.Max(0, y), zoom, true);
    }

    private void ToggleZoom() => ZoomComparison(left.View.ZoomFactor > 1 ? 1 : 3);

    private void WireImage(PhotoPane pane)
    {
        Point start = default;
        uint? pointer = null;
        double x = 0, y = 0;
        pane.Image.DoubleTapped += (_, e) => { ToggleZoom(); e.Handled = true; };
        pane.Image.PointerPressed += (_, e) =>
        {
            var p = e.GetCurrentPoint(pane.View);
            if (!p.Properties.IsLeftButtonPressed || !pane.Image.CapturePointer(e.Pointer)) return;
            start = p.Position;
            pointer = e.Pointer.PointerId;
            x = pane.View.HorizontalOffset;
            y = pane.View.VerticalOffset;
        };
        pane.Image.PointerMoved += (_, e) =>
        {
            if (pointer != e.Pointer.PointerId) return;
            var at = e.GetCurrentPoint(pane.View).Position;
            pane.View.ChangeView(x + start.X - at.X, y + start.Y - at.Y, null, true);
        };
        pane.Image.PointerReleased += (_, e) =>
        {
            if (pointer == e.Pointer.PointerId) pane.Image.ReleasePointerCapture(e.Pointer);
        };
        pane.Image.PointerCaptureLost += (_, _) => pointer = null;
        if (pane == right)
            pane.Image.Tapped += async (_, _) => await GuardAsync(() => RunAsync(ReviewReferenceAsync));
    }

    private async Task FillStripAsync(bool reveal = true)
    {
        // Keep a full-width scroll range but only materialize cards near the viewport.
        const int pitch = 92;
        strip.Width = photos.Length * pitch;
        int shown = Math.Max(8, (int)Math.Ceiling(film.ViewportWidth / pitch));
        int focus = Array.FindIndex(photos, p => p.Id == current);
        int first = reveal ? focus - shown / 2 : (int)(film.HorizontalOffset / pitch);
        int offset = Math.Clamp(first - 5, 0, Math.Max(0, photos.Length - shown - 10));
        int count = Math.Min(photos.Length, shown + 10);
        if (!reveal && offset == stripStart && count == strip.Children.Count) return;
        int revision = ++stripRevision;
        stripStart = offset;
        strip.Children.Clear();
        foreach (var batch in photos.Skip(offset).Take(count).Chunk(36))
        {
            var thumbs = await CallAsync(new { op = "thumbnails", ids = batch.Select(p => p.Id).ToArray() });
            for (int i = 0; i < batch.Length; i++)
            {
                if (revision != stripRevision || hostClosing) return;
                var photo = batch[i];
                var image = new Image { Width = 74, Height = 44, Stretch = Stretch.Uniform, Source = await BitmapAsync(thumbs[i]) };
                if (revision != stripRevision || hostClosing) return;
                string badge = photo.Id == pinned ? "Pinned" : photo.Pick == "Unmarked" ? "" : photo.Pick;
                var label = Caption(badge);
                label.HorizontalAlignment = HorizontalAlignment.Center;
                var frame = new Button
                {
                    Content = new StackPanel { Children = { image, label } }, Width = pitch - 6, Height = 73,
                    ContextFlyout = PhotoCommands(photo.Id), Padding = new Thickness(3)
                };
                ToolTipService.SetToolTip(frame, photo.Name);
                AutomationProperties.SetName(frame, $"{photo.Name}, {photo.Pick}, stack {photo.Stack}");
                if (current == photo.Id)
                {
                    frame.Style = StyleFor("AccentButtonStyle");
                    if (reveal)
                        frame.Loaded += (_, _) => frame.StartBringIntoView(new BringIntoViewOptions
                            { HorizontalAlignmentRatio = .5, AnimationDesired = false });
                }
                frame.Click += async (_, _) => await GuardAsync(() => RunAsync(async () =>
                {
                    current = photo.Id;
                    await CompareAsync();
                }));
                Canvas.SetLeft(frame, offset++ * pitch);
                strip.Children.Add(frame);
            }
        }
    }

    private void BuildActivity()
    {
        activity.Text = "Nothing imported yet.";
        issues.Visibility = Visibility.Collapsed;
        issues.IsTextSelectionEnabled = previewIssues.IsTextSelectionEnabled = true;
        var failures = RustyUi.Inset(new StackPanel { Spacing = 6, Children = { Label("Preview issues"), previewIssues } });
        failures.Visibility = Visibility.Collapsed;
        previewIssues.RegisterPropertyChangedCallback(TextBlock.TextProperty, (_, _) =>
            failures.Visibility = ShowIf(previewIssues.Text.Length > 0));
        var last = new StackPanel { Spacing = 8, Children =
        {
            RustyUi.Cells((Heading("Last task"), 1), (issueCount, 1.5)), activity, issues, failures,
            Wrapped("Check source permissions and free space. If a photo changed, save your review and start a new table.")
        }};
        Grid Score(string name, string points, string measure, bool header = false) => RustyUi.Cells(
            (RustyUi.Cell(name, muted: header), 1.25), (RustyUi.Cell(points, true, header), .6),
            (header ? Caption(measure) : Wrapped(measure), 2.6));
        var ranking = new StackPanel { Spacing = 8, Children =
        {
            Heading("How scores work"),
            Score("Factor", "Pts", "Measure", true),
            Score("Focus", "55", "Laplacian RMS at up to 960 px. Below 6 may indicate blur."),
            Score("Exposure", "20", "Detail outside deep shadows and blown highlights."),
            Score("Contrast", "15", "Luminance standard deviation, capped at 48."),
            Score("Resolution", "10", "Square root of pixel count, capped at 12 MP."),
            Wrapped("Noise and texture can score highly. Review smooth or deliberately blurred pictures yourself. Stacks compare edge patterns, color, brightness and proportions against one anchor. Exact matches use a whole-file BLAKE3 digest.")
        }};
        Grid Shortcut(string keys, string action) => RustyUi.Cells((RustyUi.Badge(keys), 1), (Wrapped(action), 1.6));
        var tips = new StackPanel { Spacing = 8, Children =
        {
            Heading("Review shortcuts"),
            Shortcut("Ctrl+O", "Add photos"), Shortcut("Ctrl+Shift+O", "Add a folder"),
            Shortcut("Ctrl+F / Esc", "Find or clear a search"), Shortcut("Ctrl+Z", "Undo a mark"),
            Shortcut("← / →", "Previous or next frame"), Shortcut("↑ / ↓", "Previous or next stack"),
            Shortcut("K / X / U", "Keep, pass or clear"), Shortcut("P", "Pin or release a reference"),
            Shortcut("Z", "Toggle linked zoom"), Wrapped("Double-click to zoom and drag to pan both images.")
        }};
        var retry = ActionButton("Retry previews", () =>
        {
            if (busy) return Task.CompletedTask;
            left.Loaded = right.Loaded = null;
            previewErrors.Clear();
            previewIssues.Text = "";
            GoTo(1);
            return Task.CompletedTask;
        });
        Page(3, "Activity", "\uE9D9", new ScrollViewer { Content = new StackPanel
            { Spacing = 12, Padding = new Thickness(0, 0, 6, 0),
                Children = { Card(last), RustyUi.Pair(Card(ranking), Card(tips), 740, 1.16) } } }, retry);
    }
}
