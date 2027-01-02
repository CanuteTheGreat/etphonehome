# Capture only inside the isolated VM's interactive CI session.
$ErrorActionPreference = 'Stop'
if ($env:COMPUTERNAME -ne 'WINCI01' -or $env:USERNAME -ne 'winci') { throw 'Expected Windows CI VM' }
New-Item -ItemType Directory -Force pictures | Out-Null
$env:ICED_BACKEND = 'tiny-skia'
foreach ($width in 800,1280) {
    foreach ($theme in 'light','dark') {
        $seen = [Collections.Generic.HashSet[string]]::new()
        foreach ($page in 'main','profiles','logs','settings','about','editor','filter-empty','filter-three','filter-broken','filter-limit') {
            $case = if ($page.StartsWith('filter-')) { $page.Substring(7) } else { 'empty' }
            $env:ETPHONEHOME_CONFIG = "$PWD\dist\$theme-$case.toml"
            $path = "pictures/$theme-$width-$page.png"
            & .\dist\pictures.exe $path $width $page
            if ($LASTEXITCODE -ne 0 -or (Get-Item $path).Length -lt 5000 -or !$seen.Add((Get-FileHash $path).Hash)) {
                throw "Failed, blank or repeated $page"
            }
        }
    }
}
