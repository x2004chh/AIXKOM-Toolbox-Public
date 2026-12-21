(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$ErrorActionPreference = 'Stop'
[IO.File]::AppendAllText((Join-Path $env:LIGHTCRAFT_CONFIG_DIR 'fake-pids.txt'), "$PID`n")
:requests while ($null -ne ($line = [Console]::ReadLine())) {
    $msg = ConvertFrom-Json -InputObject $line
    if ($null -eq $msg.id) { continue requests }
    $result = @{}
    switch ($msg.method) {
        'exit' { exit 0 }
        'timeout' { continue requests }
        'bad-format' {
            [Console]::WriteLine('{malformed')
            continue requests
        }
        'split' {
            [Console]::Write('{"jsonrpc":"2.0","id":')
            [Console]::Out.Flush()
            [Threading.Thread]::Sleep(30)
            [Console]::WriteLine(('{0},"result":"split"}}' -f $msg.id))
            continue requests
        }
        'coalesced' {
            $old = $msg.id - 1
            $future = $msg.id + 1
            $frames = '{"id":' + $old + ',"result":"old"}' + "`n" +
                '{"id":' + $future + ',"result":"future"}' + "`n" +
                '{"id":' + $msg.id + ',"result":"current"}'
            [Console]::WriteLine($frames)
            continue requests
        }
        'echo-id' { $result = $msg.id }
        'tools/call' {
            if ($msg.params.name -eq 'render_preview') {
                $marker = Join-Path $env:LIGHTCRAFT_CONFIG_DIR 'exit-on-preview'
                if ([IO.File]::Exists($marker)) {
                    [IO.File]::Delete($marker)
                    exit 0
                }
                $result = @{content = @(@{
                    type = 'image'
                    mimeType = 'image/png'
                    data = [IO.File]::ReadAllText((Join-Path $env:LIGHTCRAFT_CONFIG_DIR 'preview.base64'))
                })}
            } elseif ($msg.params.arguments.id -eq 'library.import') {
                $result = @{structuredContent = @{imported = @('fake-photo')}}
            }
        }
    }
    $reply = @{jsonrpc = '2.0'; id = $msg.id; result = $result} | ConvertTo-Json -Depth 10 -Compress
    [Console]::WriteLine($reply)
}
