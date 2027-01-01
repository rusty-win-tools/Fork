using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly List<(ScrollViewer Body, StackPanel Activity, ProgressBar Bar, TextBlock Label, Button Cancel)> forkPages = [];
    private readonly DispatcherTimer watcher = new() { Interval = TimeSpan.FromSeconds(2) };
    private readonly DispatcherTimer filterDelay = new() { Interval = TimeSpan.FromMilliseconds(220) };
    private readonly TextBox source = new() { Header = "Original folder", PlaceholderText = "Choose, drop or paste an existing local folder", MaxLength = 4096 };
    private readonly TextBox parent = new() { Header = "Parent for the working copy", MaxLength = 4096 };
    private readonly TextBox name = new() { Header = "New working folder name", MaxLength = 255 };
    private readonly ListView projects = new() { MaxHeight = 190 };
    private readonly TextBlock projectDetails = PathText("");
    private readonly StackPanel savedProjects = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly Border projectsEmpty = new();
    private readonly TextBlock warnings = PathText("");
    private readonly TextBlock projectSummary = PathText("");
    private readonly Border projectFacts = new();
    private readonly StackPanel noProject = new() { Spacing = 10 };
    private readonly StackPanel projectHeader = new() { Spacing = 8, Visibility = Visibility.Collapsed };
    private readonly TextBlock watchStatus = PathText("");
    private readonly Panel openLocations = RustyUi.Toolbar();
    private readonly StackPanel changes = new() { Spacing = 10, Visibility = Visibility.Collapsed };
    private readonly ContentControl snapshot = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
    private readonly TextBox query = new() { PlaceholderText = "Search relative paths" };
    private readonly ComboBox filter = new()
    {
        Items = { "Differences", "Copy changed", "Original changed", "Conflicts", "All paths" }, SelectedIndex = 0
    };
    private readonly ComboBox direction = new() { Items = { "Copy → Original", "Original → Copy" }, SelectedIndex = 0 };
    private readonly ListView entries = new() { MaxHeight = 300 };
    private readonly TextBlock rowInfo = PathText("");
    private readonly Border changeHeader = new();
    private readonly Border noChanges = new();
    private readonly Border rowDetails = new();
    private readonly StackPanel selectedPath = new() { Spacing = 8 };
    private readonly Button previousChanges = new() { Content = "Previous" };
    private readonly Button nextChanges = new() { Content = "Next" };
    private readonly TextBlock changeRange = PathText("");
    private readonly TextBlock checkedCount = PathText("");
    private readonly HashSet<int> selected = [];
    private JsonElement[] library = [], shown = [];
    private string projectId = "", activeQuery = "";
    private int offset, total, activeFilter, changeRequest;
    private ulong revision;
    private bool forkBusy, polling, canCancel, foldersMatch;

    private static TextBlock PathText(string text) => new()
    {
        Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true, VerticalAlignment = VerticalAlignment.Center
    };

    private static TextBlock Hint(string text)
    {
        var hint = Caption(text);
        hint.TextWrapping = TextWrapping.Wrap;
        hint.TextTrimming = TextTrimming.None;
        return hint;
    }

    private static Grid Columns(FrameworkElement left, FrameworkElement right)
    {
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition());
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(right, 1);
        grid.Children.Add(left);
        grid.Children.Add(right);
        return grid;
    }

    private Button Local(string label, Action work) => ActionButton(label, () => { work(); return Task.CompletedTask; });

    private static Grid Versions(string first, string second, string baseline, string left = "Original", string right = "Working copy")
    {
        static Border Value(string title, string detail) => RustyUi.Inset(new StackPanel
        {
            Spacing = 4, Children = { Heading(title), PathText(detail) }
        });
        return RustyUi.Tiles(new[] { Value(left, first), Value(right, second), Value("Base", baseline) }, 210, 3);
    }

    private static Grid CurrentVersions(JsonElement item)
    {
        var details = item.GetProperty("details");
        return Versions(details[0].GetString() ?? "", details[1].GetString() ?? "", details[2].GetString() ?? "");
    }

    private Grid ForkPage(params FrameworkElement[] children)
    {
        var body = new StackPanel { Spacing = 12, Padding = new(0, 0, 6, 4) };
        foreach (var child in children) body.Children.Add(child);
        var scroll = new ScrollViewer { Content = body, HorizontalScrollMode = ScrollMode.Disabled };
        int pageIndex = forkPages.Count;
        scroll.SizeChanged += (_, args) =>
        {
            var height = args.NewSize.Height;
            switch (pageIndex)
            {
                case 0: projects.MaxHeight = Math.Clamp(height - 325, 180, 580); break;
                case 1: entries.MaxHeight = Math.Clamp(height - 370, 190, 740); break;
                case 2: lines.Height = Math.Clamp(height - 345, 200, 800); break;
                case 3: actions.MaxHeight = Math.Clamp(height - 280, 180, 650); break;
                case 4: receipt.Height = Math.Clamp(height - 275, 200, 750); break;
            }
        };
        var progress = new ProgressBar();
        var label = Caption("");
        label.VerticalAlignment = VerticalAlignment.Center;
        label.TextWrapping = TextWrapping.Wrap;
        label.MaxLines = 2;
        var cancel = ActionButton("Cancel", CancelJob);
        var activity = new StackPanel
        {
            Spacing = 8, Visibility = Visibility.Collapsed, Children = { Columns(label, cancel), progress }
        };
        forkPages.Add((scroll, activity, progress, label, cancel));
        var page = new Grid { RowSpacing = 8 };
        page.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        page.RowDefinitions.Add(new RowDefinition());
        Grid.SetRow(scroll, 1);
        page.Children.Add(activity);
        page.Children.Add(scroll);
        return page;
    }

    private async Task ForkTask(string title, Func<Task> work)
    {
        if (forkBusy) return;
        filterDelay.Stop();
        changeRequest++;
        forkBusy = true;
        try
        {
            foreach (var page in forkPages)
            {
                page.Body.IsEnabled = false;
                page.Activity.Visibility = Visibility.Visible;
                page.Bar.IsIndeterminate = true;
                page.Label.Text = title;
                page.Cancel.Visibility = Visibility.Collapsed;
            }
            await work();
        }
        finally
        {
            forkBusy = false;
            foreach (var page in forkPages)
            {
                page.Body.IsEnabled = true;
                page.Activity.Visibility = Visibility.Collapsed;
                page.Bar.IsIndeterminate = false;
            }
        }
    }

    private async Task<JsonElement> Job(object request, bool writing = false)
    {
        await CallAsync(request);
        canCancel = !writing;
        foreach (var page in forkPages)
        {
            page.Cancel.Visibility = ShowIf(!writing);
            if (writing) page.Label.Text = "Verifying reviewed folders. Keep Fork open until the operation finishes.";
        }
        try
        {
            while (true)
            {
                var result = await CallAsync(new { op = "status" });
                if (!result.GetProperty("running").GetBoolean()) return result;
                string? label = result.GetProperty("label").GetString();
                if (!string.IsNullOrWhiteSpace(label))
                    foreach (var page in forkPages) page.Label.Text = label;
                await Task.Delay(175);
            }
        }
        finally
        {
            canCancel = false;
            foreach (var page in forkPages) page.Cancel.Visibility = Visibility.Collapsed;
        }
    }

    private void BuildPages()
    {
        ReceivePathsAsync = ReviewForkInputs;
        CanClosePreviewAsync = async () =>
        {
            if (forkBusy)
            {
                Notify("Wait for the operation to finish. Read-only scans can be cancelled.");
                return false;
            }
            return (token == 0 && selected.Count == 0 && name.Text.Length == 0 && source.Text.Length == 0 && parent.Text.Length == 0)
                || await ConfirmAsync("Close Fork?", "Unsaved folder choices, selections and reviews will be lost. Saved projects and files will not change.", "Close");
        };
        AddPage("Projects", "\uE8B7", ProjectsPage(), LoadProjects);
        AddPage("Changes", "\uE8AB", ChangesPage());
        AddPage("Inspect", "\uE8A1", InspectPage());
        AddPage("Review", "\uE73A", ReviewPage());
        AddPage("Recovery", "\uE777", RecoveryPage());
        AddPage("Guide", "\uE82D", ForkGuide());
        RegisterForkCommands();
        watcher.Tick += async (_, _) =>
        {
            if (revision == 0 || polling || forkBusy) return;
            polling = true;
            var id = revision;
            try
            {
                var stale = await CallAsync(new { op = "stale", revision = id });
                if (!forkBusy && revision == id && stale.GetBoolean()) ExpireScan();
            }
            catch (PreviewException) { if (!forkBusy && revision == id) ExpireScan(); }
            catch (OperationCanceledException) { watcher.Stop(); }
            finally { polling = false; }
        };
    }

    partial void OnPreviewClosed()
    {
        watcher.Stop();
        filterDelay.Stop();
        columnDelay.Stop();
    }

    private Grid ProjectsPage()
    {
        foreach (var field in new[] { source, parent, name })
        {
            field.TextChanged += (_, _) => { if (required == "CREATE") ClearReview(); };
        }
        var chooseParent = ActionButton("Browse", async () =>
        {
            if (await OpenFolderAsync() is not string folder) return;
            if (source.Text.Length == 0) { Notify("Choose an original first."); return; }
            if (name.Text.Length == 0) await ReviewForkInputs([source.Text, folder]);
            else
            {
                if (name.Text.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) { Notify("Enter a folder name, not a path."); return; }
                await StageForkInputs([source.Text, Path.Combine(folder, name.Text)], false);
            }
        });
        var chooseSource = ActionButton("Browse", PickOriginal);
        chooseParent.VerticalAlignment = chooseSource.VerticalAlignment = VerticalAlignment.Bottom;
        AutomationProperties.SetName(chooseSource, "Choose original folder");
        ToolTipService.SetToolTip(chooseSource, "Choose original folder (Ctrl+O)");
        AutomationProperties.SetName(chooseParent, "Choose parent for the working copy");
        ToolTipService.SetToolTip(chooseParent, "Choose parent for the working copy");
        parent.PlaceholderText = "Directory for the new folder";
        name.PlaceholderText = "A folder that does not exist yet";
        AutomationProperties.SetName(projects, "Saved working copies");
        var savedBackup = ActionButton("Last backup", SavedBackup);
        projects.SelectionChanged += (_, _) =>
        {
            if (projects.SelectedIndex < 0) return;
            var selectedProject = library[projects.SelectedIndex];
            projectDetails.Text = ProjectLabel(selectedProject);
            savedBackup.Visibility = ShowIf(selectedProject.GetProperty("backup").GetString() is { Length: > 0 });
        };
        var preview = ActionButton("Preview full copy", PreviewCopy, true);
        ToolTipService.SetToolTip(preview, "Preview full copy (Ctrl+Enter)");
        var draft = Card(new StackPanel
        {
            Spacing = 10,
            Children =
            {
                Heading("New working copy"), Hint("Drop an original folder, optionally followed by the copy’s parent."),
                Columns(source, chooseSource), Columns(parent, chooseParent), name,
                Hint("Hidden files and empty folders are included. Links and existing destinations are not allowed."),
                RustyUi.Toolbar(preview, ActionButton("Suggest location", () => ReviewForkInputs([source.Text])), ActionButton("Clear", ClearDraft))
            }
        });
        draft.VerticalAlignment = VerticalAlignment.Top;
        projectsEmpty.Child = RustyUi.Empty("\uE8B7", "No saved projects",
            "Create and verify a working copy to track changes against its original folder.");
        var titles = RustyUi.Inset(ProjectColumns("Original", "Working copy", true));
        titles.Padding = new(10, 6, 10, 6);
        savedProjects.Children.Add(titles);
        savedProjects.Children.Add(projects);
        savedProjects.Children.Add(RustyUi.Inset(projectDetails));
        savedProjects.Children.Add(RustyUi.Toolbar(ActionButton("Open and rescan", OpenProject, true),
            ActionButton("Original", () => OpenSaved(0)), ActionButton("Working copy", () => OpenSaved(1)), savedBackup));
        var saved = Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Columns(Heading("Saved projects"), ActionButton("Refresh", LoadProjects)), warnings, projectsEmpty, savedProjects
            }
        });
        saved.VerticalAlignment = VerticalAlignment.Top;
        return ForkPage(retainedPanel, RustyUi.Pair(draft, saved, 770));
    }

    private static string ProjectLabel(JsonElement info)
    {
        string label = $"Original: {info.GetProperty("source").GetString()}\nWorking copy: {info.GetProperty("copy").GetString()}";
        if (info.GetProperty("backup").GetString() is string backup) label += $"\nLast backup: {backup}";
        return label;
    }

    private Task LoadProjects() => ForkTask("Reading project records…", ReadProjects);

    private async Task ReadProjects()
    {
        var result = await CallAsync(new { op = "projects" });
        warnings.Text = string.Join("\n", result.GetProperty("warnings").EnumerateArray().Select(item => item.GetString()));
        warnings.Visibility = ShowIf(warnings.Text.Length > 0);
        var id = projects.SelectedIndex >= 0 ? library[projects.SelectedIndex].GetProperty("project").GetString() : projectId;
        projects.Items.Clear();
        library = result.GetProperty("projects").EnumerateArray().ToArray();
        foreach (var project in library) projects.Items.Add(SavedProjectRow(project));
        projectsEmpty.Visibility = ShowIf(library.Length == 0);
        savedProjects.Visibility = ShowIf(library.Length != 0);
        if (library.Length > 0) projects.SelectedIndex = Math.Max(0, Array.FindIndex(library, item => item.GetProperty("project").GetString() == id));
    }

    private Task PreviewCopy() => ForkTask("Checking the original and destination…", async () =>
    {
        if (!await CanReplaceReview()) return;
        var plan = await Job(new { op = "previewCopy", source = source.Text, parent = parent.Text, name = name.Text });
        string message = $"From: {plan.GetProperty("source").GetString()}\nTo: {plan.GetProperty("copy").GetString()}\n\n"
            + $"{plan.GetProperty("files").GetInt32():N0} files  ·  {plan.GetProperty("folders").GetInt32():N0} folders  ·  {plan.GetProperty("bytes").GetUInt64():N0} bytes\n\n"
            + "A full independent copy will be created and verified. Existing folders will not be replaced. Allow enough free space for all files.";
        ShowReview(plan, message);
        await LoadActions(token, 0);
    });

    private Task OpenProject()
    {
        if (projects.SelectedIndex < 0) { Notify("Select a saved project."); return Task.CompletedTask; }
        return ScanProject(library[projects.SelectedIndex].GetProperty("project").GetString() ?? "");
    }

    private Task Rescan() => ScanProject(projectId);

    private Task ScanProject(string id) => ForkTask("Checking both folders…", async () =>
    {
        if (id.Length == 0) { Notify("Open a saved project first."); return; }
        if ((selected.Count > 0 || token != 0) && !await ConfirmAsync("Replace the current comparison?",
            "A successful scan will clear the current selection and pending review. Files will not change.", "Rescan")) return;
        var result = await Job(new { op = "open", project = id });
        ClearScan();
        await ShowSession(result);
    });

    private void ClearScan()
    {
        watcher.Stop();
        filterDelay.Stop();
        changeRequest++;
        revision = 0;
        selected.Clear();
        entries.Items.Clear();
        shown = [];
        changes.Visibility = Visibility.Collapsed;
        openLocations.Visibility = Visibility.Collapsed;
        projectHeader.Visibility = Visibility.Collapsed;
        noProject.Visibility = Visibility.Visible;
        projectSummary.Text = "";
        projectSummary.ContextFlyout = null;
        watchStatus.Text = "";
        ClearReview();
        ClearInspection();
    }

    private void ExpireScan()
    {
        watcher.Stop();
        filterDelay.Stop();
        changeRequest++;
        revision = 0;
        snapshot.IsEnabled = false;
        openLocations.Visibility = Visibility.Collapsed;
        ClearInspection();
        if (required != "CREATE") ClearReview();
        if (hostIndex == 2 || (hostIndex == 3 && required != "CREATE")) GoTo(1);
        watchStatus.Text = "Files changed. These results and checks are now read-only. Rescan to compare again.";
        Notify("Files changed. Rescan the project on Changes.", InfoBarSeverity.Warning);
    }

    private async Task ShowSession(JsonElement data)
    {
        var info = data.GetProperty("info");
        projectId = info.GetProperty("project").GetString() ?? "";
        revision = data.GetProperty("revision").GetUInt64();
        lastBackup = info.GetProperty("backup").GetString() ?? "";
        foldersMatch = data.GetProperty("copy").GetInt32() == 0 && data.GetProperty("original").GetInt32() == 0
            && data.GetProperty("conflicts").GetInt32() == 0;
        projectSummary.Text = ProjectLabel(info);
        projectFacts.Child = RustyUi.Toolbar(
            RustyUi.Badge($"{data.GetProperty("count").GetInt32():N0} paths"),
            RustyUi.Badge($"{data.GetProperty("copy").GetInt32():N0} copy changes"),
            RustyUi.Badge($"{data.GetProperty("original").GetInt32():N0} original changes"),
            RustyUi.Badge($"{data.GetProperty("conflicts").GetInt32():N0} conflicts"));
        var menu = new MenuFlyout();
        menu.Items.Add(ForkMenu("Copy original folder path", () => CopyForkText(info.GetProperty("source").GetString() ?? "")));
        menu.Items.Add(ForkMenu("Copy working folder path", () => CopyForkText(info.GetProperty("copy").GetString() ?? "")));
        projectSummary.ContextFlyout = menu;
        watchStatus.Text = data.GetProperty("watched").GetBoolean()
            ? "Watching for edits. Rescan after changing files." : "Live notifications unavailable. Both trees will still be rechecked before any write.";
        query.Text = "";
        filter.SelectedIndex = direction.SelectedIndex = 0;
        snapshot.IsEnabled = true;
        noProject.Visibility = Visibility.Collapsed;
        projectHeader.Visibility = Visibility.Visible;
        changes.Visibility = Visibility.Visible;
        openLocations.Visibility = Visibility.Visible;
        openLocations.Children[2].Visibility = ShowIf(lastBackup.Length > 0);
        watcher.Start();
        GoTo(1);
        await LoadChanges(0, 0, "");
    }

    private Grid ChangesPage()
    {
        openLocations.Children.Add(ActionButton("Open working copy", () => OpenLocation(1)));
        openLocations.Children.Add(ActionButton("Original folder", () => OpenLocation(0)));
        openLocations.Children.Add(ActionButton("Last backup", () => ReadBackup(lastBackup)));
        noProject.Children.Add(RustyUi.Empty("\uE8AB", "No current comparison",
            "Open a saved project or create a working copy first. Rescan an open project to refresh its file list."));
        noProject.Children.Add(Local("Choose project", () => GoTo(0)));
        projectHeader.Children.Add(projectFacts);
        projectHeader.Children.Add(RustyUi.Pair(projectSummary, openLocations, 720, 1.3));
        projectHeader.Children.Add(watchStatus);
        AutomationProperties.SetName(query, "Filter changes by path");
        AutomationProperties.SetName(filter, "Change type");
        AutomationProperties.SetName(direction, "Merge direction");
        AutomationProperties.SetName(entries, "Original and working copy changes");
        entries.SelectionChanged += (_, _) =>
        {
            selectedPath.Visibility = ShowIf(entries.SelectedIndex >= 0);
            if (entries.SelectedIndex < 0) return;
            var item = shown[entries.SelectedIndex];
            rowInfo.Text = $"{item.GetProperty("name").GetString()}  ·  {item.GetProperty("status").GetString()}";
            rowDetails.Child = CurrentVersions(item);
        };
        direction.SelectionChanged += (_, _) =>
        {
            if (inspectDirection.SelectedIndex != direction.SelectedIndex) inspectDirection.SelectedIndex = direction.SelectedIndex;
            ClearSelection();
        };
        query.KeyDown += async (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter) { e.Handled = true; await GuardAsync(Search); }
        };
        query.TextChanged += (_, _) =>
        {
            if (forkBusy || revision == 0) return;
            changeRequest++;
            filterDelay.Stop();
            filterDelay.Start();
        };
        filterDelay.Tick += async (_, _) =>
        {
            filterDelay.Stop();
            if (revision != 0 && !forkBusy && hostIndex == 1)
                await GuardAsync(() => LoadChanges(0, filter.SelectedIndex, query.Text, true));
        };
        filter.SelectionChanged += async (_, _) =>
        {
            if (!forkBusy && revision != 0 && filter.SelectedIndex >= 0) await GuardAsync(Search);
        };
        entries.IsItemClickEnabled = true;
        entries.ItemClick += async (_, args) =>
        {
            if (forkBusy || revision == 0) return;
            entries.SelectedItem = args.ClickedItem;
            await GuardAsync(Inspect);
        };
        previousChanges.Click += async (_, _) => await GuardAsync(() => PageChanges(-100));
        nextChanges.Click += async (_, _) => await GuardAsync(() => PageChanges(100));
        changeHeader.Style = StyleFor("Inset");
        changeHeader.Padding = new(10, 6, 10, 6);
        changeHeader.Child = ChangeColumns(new Border { Width = 32 }, "Relative path", "Status", "Original", "Working copy", true);
        selectedPath.Children.Add(Columns(rowInfo, ActionButton("Inspect path", Inspect)));
        selectedPath.Children.Add(rowDetails);
        ToolTipService.SetToolTip(query, "Search relative paths (Ctrl+F)");
        direction.Header = "Merge direction";
        var merge = ActionButton("Review merge", ReviewMerge, true);
        ToolTipService.SetToolTip(merge, "Review merge (Ctrl+Enter)");
        var mergeActions = RustyUi.Toolbar(ActionButton("Select incoming", Incoming), Local("Clear checks", ClearSelection), merge);
        mergeActions.VerticalAlignment = VerticalAlignment.Bottom;
        changes.Children.Add(Card(new StackPanel
        {
            Spacing = 8,
            Children =
            {
                Row(filter, query, RustyUi.Toolbar(ActionButton("Filter", Search), ActionButton("Reset", ResetFilter))),
                Columns(changeRange, RustyUi.Toolbar(previousChanges, nextChanges)),
                changeHeader, entries, noChanges,
                RustyUi.Pair(direction, mergeActions, 600, .55),
                Hint("Switching direction clears checks. Select incoming includes all matching sender edits and removals, excluding conflicts. Check folder contents individually."),
                selectedPath
            }
        }));
        changes.Children.Add(Columns(Hint("Retiring the project keeps the working folder under a new name."),
            ActionButton("Review discard…", ReviewDiscard)));
        snapshot.Content = changes;
        return ForkPage(Card(new StackPanel { Spacing = 8, Children =
        {
            Columns(Heading("Project snapshot"), ActionButton("Rescan", Rescan)), noProject, projectHeader
        } }), snapshot);
    }

    private Task OpenLocation(int side) => ForkTask("Checking the selected folder…", async () =>
    {
        var path = await CallAsync(new { op = "folder", revision, side });
        await ShowFolder(path);
    });

    private Task Search() => ForkTask("Filtering paths…", () => LoadChanges(0, filter.SelectedIndex, query.Text));

    private Task ResetFilter() => ForkTask("Resetting filters…", async () =>
    {
        query.Text = "";
        filter.SelectedIndex = 0;
        await LoadChanges(0, 0, "");
    });

    private Task PageChanges(int step)
    {
        int next = offset + step;
        return next < 0 || next >= total ? Task.CompletedTask
            : ForkTask("Reading paths…", () => LoadChanges(next, activeFilter, activeQuery));
    }

    private async Task LoadChanges(int start, int mode, string search, bool typing = false)
    {
        int request = ++changeRequest;
        var data = await CallAsync(new { op = "changes", revision, offset = start, filter = mode, query = search });
        if (request != changeRequest || hostClosing || (typing && hostIndex != 1)) return;
        total = data.GetProperty("total").GetInt32();
        offset = start;
        activeFilter = mode;
        activeQuery = search;
        shown = data.GetProperty("rows").EnumerateArray().ToArray();
        DisplayChanges();
    }

    private static string ItemDescription(JsonElement item)
    {
        var values = item.GetProperty("details");
        return $"{item.GetProperty("name").GetString()}  ·  {item.GetProperty("status").GetString()}\n"
            + $"Original: {values[0].GetString()}\nCopy: {values[1].GetString()}\nBase: {values[2].GetString()}";
    }

    private void ShowRange()
    {
        checkedCount.Text = $"{selected.Count:N0} checked across filters";
        changeRange.Text = total > 0 ? $"{offset + 1:N0}–{offset + shown.Length:N0} of {total:N0}  ·  {checkedCount.Text}" : checkedCount.Text;
    }

    private static Grid ChangeColumns(FrameworkElement check, string path, string state, string original, string working, bool header = false) =>
        Row(check, RustyUi.Cells((RustyUi.Cell(path, muted: header), 2.7), (RustyUi.Cell(state, muted: true), 1.5),
            (RustyUi.Cell(original, numeric: true, muted: header), 1.1),
            (RustyUi.Cell(working, numeric: true, muted: header), 1.15)), new Grid());

    private void DisplayChanges()
    {
        int prior = entries.SelectedIndex;
        entries.Items.Clear();
        changeHeader.Visibility = entries.Visibility = selectedPath.Visibility = ShowIf(shown.Length > 0);
        previousChanges.Visibility = nextChanges.Visibility = ShowIf(total > 100);
        previousChanges.IsEnabled = offset > 0;
        nextChanges.IsEnabled = offset + shown.Length < total;
        noChanges.Visibility = ShowIf(total == 0);
        if (total == 0)
        {
            bool match = foldersMatch && activeFilter == 0 && activeQuery.Length == 0;
            noChanges.Child = match
                ? RustyUi.Empty("\uE73A", "Folders match", "Choose All paths to inspect matching entries, or rescan after making edits.")
                : RustyUi.Empty("\uE721", "No matching paths", "Try another search or switch to All paths.");
        }
        foreach (var item in shown)
        {
            int index = item.GetProperty("index").GetInt32();
            var key = item.GetProperty("name").GetString() ?? "";
            var check = new CheckBox
            {
                IsEnabled = item.GetProperty("selectable").GetBoolean(), IsChecked = selected.Contains(index), MinWidth = 32, Width = 32
            };
            AutomationProperties.SetName(check, $"Include {key} in the merge review");
            check.Click += (_, _) =>
            {
                if (check.IsChecked == true) selected.Add(index);
                else selected.Remove(index);
                InvalidateMerge();
                ShowRange();
            };
            var sizes = item.GetProperty("sizes");
            var state = item.GetProperty("status").GetString() ?? "";
            var row = new ListViewItem
            {
                Content = ChangeColumns(check, key, state, sizes[0].GetString() ?? "", sizes[1].GetString() ?? ""),
                Style = StyleFor("ResultItem"), Padding = new(10, 3, 10, 3)
            };
            ChangeMenu(row, item);
            ToolTipService.SetToolTip(row, ItemDescription(item));
            AutomationProperties.SetName(row, $"{key}, {state}, original: {sizes[0].GetString()}, working copy: {sizes[1].GetString()}");
            entries.Items.Add(row);
        }
        if (shown.Length > 0) entries.SelectedIndex = Math.Clamp(prior, 0, shown.Length - 1);
        ShowRange();
    }

    private void ClearSelection()
    {
        selected.Clear();
        InvalidateMerge();
        DisplayChanges();
    }

    private void InvalidateMerge()
    {
        if (required is "MERGE" or "OVERRIDE") ClearReview();
        inspectCheck.IsChecked = selected.Contains(inspected);
    }

    private Task Incoming() => ForkTask("Selecting matching incoming changes…", async () =>
    {
        if (activeFilter != filter.SelectedIndex || activeQuery != query.Text) await LoadChanges(0, filter.SelectedIndex, query.Text);
        var ids = await CallAsync(new { op = "incoming", revision, filter = activeFilter, query = activeQuery, reverse = direction.SelectedIndex == 1 });
        selected.Clear();
        selected.UnionWith(ids.EnumerateArray().Select(id => id.GetInt32()));
        InvalidateMerge();
        DisplayChanges();
        Notify(selected.Count == 0 ? "No incoming edits in this filter. Conflicts and destination changes are excluded."
            : $"Checked {selected.Count:N0} incoming paths, including any removals. Review the destination before applying.");
    });
}
