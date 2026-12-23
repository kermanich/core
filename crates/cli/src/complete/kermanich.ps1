# Completion of kermanich for PowerShell.
Register-ArgumentCompleter -Native -CommandName kermanich, kerm -ScriptBlock {
    param($word, $ast, $cursor)
    # As one text: PowerShell drops empty words on the way to a program.
    $length = [Math]::Max(0, $cursor - $ast.Extent.StartOffset)
    $line = $ast.Extent.Text.PadRight($length).Substring(0, $length)
    $how = 'end'
    $found = @()
    foreach ($l in (& $ast.CommandElements[0].Extent.Text __complete line $line 2>$null)) {
        if ($l.StartsWith(':')) { $how = $l.Substring(1); continue }
        $value, $about = $l -split "`t", 2
        if (-not $about) { $about = $value }
        $found += [System.Management.Automation.CompletionResult]::new($value, $value, 'ParameterValue', $about)
    }
    if ($found.Count -eq 0 -and ($how -eq 'files' -or $how -eq 'folders')) {
        $found = [System.Management.Automation.CompletionCompleters]::CompleteFilename($word)
    }
    $found
}
