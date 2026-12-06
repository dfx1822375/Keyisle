param([string]$Destination=(Join-Path $PSScriptRoot '..\assets'))
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Drawing

function New-RoundedRectPath([float]$x,[float]$y,[float]$w,[float]$h,[float]$r) {
 $d=$r*2.0
 $p=[Drawing.Drawing2D.GraphicsPath]::new()
 $p.AddArc($x,$y,$d,$d,180,90)
 $p.AddArc($x+$w-$d,$y,$d,$d,270,90)
 $p.AddArc($x+$w-$d,$y+$h-$d,$d,$d,0,90)
 $p.AddArc($x,$y+$h-$d,$d,$d,90,90)
 $p.CloseFigure()
 return $p
}

$frames=@()
foreach($size in @(512,256,128,96,72,64,48,40,32,24,20,16)){
 $bitmap=[Drawing.Bitmap]::new($size,$size,[Drawing.Imaging.PixelFormat]::Format32bppArgb)
 $graphics=[Drawing.Graphics]::FromImage($bitmap)
 $outer=New-RoundedRectPath 2 2 60 60 17
 $rimPath=New-RoundedRectPath 3.2 3.2 57.6 57.6 15.8
 $bgBrush=[Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.PointF]::new(6,4),[Drawing.PointF]::new(58,60),[Drawing.ColorTranslator]::FromHtml('#34D3C5'),[Drawing.ColorTranslator]::FromHtml('#133F4D'))
 $blend=[Drawing.Drawing2D.ColorBlend]::new()
 $blend.Colors=@([Drawing.ColorTranslator]::FromHtml('#34D3C5'),[Drawing.ColorTranslator]::FromHtml('#147D79'),[Drawing.ColorTranslator]::FromHtml('#133F4D'))
 $blend.Positions=@([single]0.0,[single]0.52,[single]1.0)
 $bgBrush.InterpolationColors=$blend
 $sheenPath=[Drawing.Drawing2D.GraphicsPath]::new()
 $sheenPath.AddEllipse(-18,-22,74,74)
 $sheenBrush=[Drawing.Drawing2D.PathGradientBrush]::new($sheenPath)
 $sheenBrush.CenterPoint=[Drawing.PointF]::new(19,13)
 $sheenBrush.CenterColor=[Drawing.Color]::FromArgb(124,255,255,255)
 $sheenBrush.SurroundColors=@([Drawing.Color]::FromArgb(0,255,255,255))
 $rimBrush=[Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.PointF]::new(6,4),[Drawing.PointF]::new(56,58),[Drawing.Color]::FromArgb(196,255,255,255),[Drawing.Color]::FromArgb(42,153,246,228))
 $rimPen=[Drawing.Pen]::new($rimBrush,$(if($size -le 20){2.8}else{2.2}))
 $strokeWidth=$(if($size -le 20){5.2}elseif($size -le 32){4.8}else{4.4})
 $pen=[Drawing.Pen]::new([Drawing.Color]::White,$strokeWidth)
 $isleBrush=[Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.PointF]::new(15,49),[Drawing.PointF]::new(49,49),[Drawing.Color]::FromArgb(170,153,246,228),[Drawing.Color]::FromArgb(170,153,246,228))
 $isleBlend=[Drawing.Drawing2D.ColorBlend]::new()
 $isleBlend.Colors=@([Drawing.Color]::FromArgb(170,153,246,228),[Drawing.Color]::White,[Drawing.Color]::FromArgb(170,153,246,228))
 $isleBlend.Positions=@([single]0.0,[single]0.5,[single]1.0)
 $isleBrush.InterpolationColors=$isleBlend
 $islePen=[Drawing.Pen]::new($isleBrush,$(if($size -le 20){4.6}else{4.0}))
 $dotBrush=[Drawing.SolidBrush]::new([Drawing.ColorTranslator]::FromHtml('#A7F3D0'))
 $stream=[IO.MemoryStream]::new()
 try{
  $graphics.Clear([Drawing.Color]::Transparent)
  $graphics.SmoothingMode=[Drawing.Drawing2D.SmoothingMode]::AntiAlias
  $graphics.PixelOffsetMode=[Drawing.Drawing2D.PixelOffsetMode]::HighQuality
  $graphics.ScaleTransform($size/64.0,$size/64.0)
  $graphics.FillPath($bgBrush,$outer)
  $graphics.SetClip($outer)
  $graphics.FillPath($sheenBrush,$sheenPath)
  $graphics.ResetClip()
  $graphics.DrawPath($rimPen,$rimPath)
  $pen.StartCap=[Drawing.Drawing2D.LineCap]::Round
  $pen.EndCap=[Drawing.Drawing2D.LineCap]::Round
  $pen.LineJoin=[Drawing.Drawing2D.LineJoin]::Round
  $graphics.DrawEllipse($pen,16.3,16.3,16.4,16.4)
  if($size -ge 24){$graphics.FillEllipse($dotBrush,21.1,21.1,4.2,4.2)}
  $graphics.DrawLine($pen,30.8,30.2,43.5,41.2)
  $graphics.DrawLine($pen,36.8,35.4,41.4,30.8)
  $graphics.DrawLine($pen,41.2,39.2,45.0,35.4)
  $islePen.StartCap=[Drawing.Drawing2D.LineCap]::Round
  $islePen.EndCap=[Drawing.Drawing2D.LineCap]::Round
  $graphics.DrawBezier($islePen,16.0,48.5,23.0,53.2,41.0,53.2,48.0,48.5)
  if($size -eq 512){
   $bitmap.Save((Join-Path $Destination 'keyisle-preview.png'),[Drawing.Imaging.ImageFormat]::Png)
  }else{
   $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
   $frames+=,@{Size=$size;Bytes=$stream.ToArray()}
  }
 }finally{
  $graphics.Dispose();$bitmap.Dispose();$outer.Dispose();$rimPath.Dispose()
  $bgBrush.Dispose();$sheenPath.Dispose();$sheenBrush.Dispose();$rimBrush.Dispose()
  $rimPen.Dispose();$pen.Dispose();$isleBrush.Dispose();$islePen.Dispose()
  $dotBrush.Dispose();$stream.Dispose()
 }
}

$file=[IO.File]::Create((Join-Path $Destination 'keyisle.ico'))
$writer=[IO.BinaryWriter]::new($file)
try{
 $writer.Write([uint16]0);$writer.Write([uint16]1);$writer.Write([uint16]$frames.Count)
 $offset=6+16*$frames.Count
 foreach($frame in $frames){
  $dimension=if($frame.Size -eq 256){0}else{$frame.Size}
  $writer.Write([byte]$dimension);$writer.Write([byte]$dimension);$writer.Write([byte]0);$writer.Write([byte]0)
  $writer.Write([uint16]1);$writer.Write([uint16]32);$writer.Write([uint32]$frame.Bytes.Length);$writer.Write([uint32]$offset)
  $offset+=$frame.Bytes.Length
 }
 foreach($frame in $frames){$writer.Write([byte[]]$frame.Bytes)}
}finally{$writer.Dispose();$file.Dispose()}
Write-Output 'Generated Keyisle Plan A Liquid Glass icon with 11 DPI-specific frames and a 512 px preview.'

# NSIS scales its sidebar to the dialog. Start with a 3x image for high-DPI Windows.
$scale=3
$banner=[Drawing.Bitmap]::new((164*$scale),(314*$scale),[Drawing.Imaging.PixelFormat]::Format24bppRgb)
$canvas=[Drawing.Graphics]::FromImage($banner)
$logo=[Drawing.Image]::FromFile((Join-Path $Destination 'keyisle-preview.png'))
$bgGrad=[Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.PointF]::new(0,0),[Drawing.PointF]::new(164,314),[Drawing.ColorTranslator]::FromHtml('#f3f9fe'),[Drawing.ColorTranslator]::FromHtml('#d7e8f5'))
$titleFont=[Drawing.Font]::new('Segoe UI',18,[Drawing.FontStyle]::Bold)
$ink=[Drawing.SolidBrush]::new([Drawing.ColorTranslator]::FromHtml('#143038'))
$format=[Drawing.StringFormat]::new();$format.Alignment=[Drawing.StringAlignment]::Center
try{
 $canvas.ScaleTransform($scale,$scale)
 $canvas.FillRectangle($bgGrad,0,0,164,314)
 $canvas.InterpolationMode=[Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
 $canvas.PixelOffsetMode=[Drawing.Drawing2D.PixelOffsetMode]::HighQuality
 $canvas.TextRenderingHint=[Drawing.Text.TextRenderingHint]::AntiAliasGridFit
 $canvas.DrawImage($logo,34,78,96,96)
 $canvas.DrawString('Keyisle',$titleFont,$ink,[Drawing.RectangleF]::new(0,190,164,38),$format)
 $banner.Save((Join-Path $Destination 'keyisle-installer.bmp'),[Drawing.Imaging.ImageFormat]::Bmp)
}finally{$canvas.Dispose();$banner.Dispose();$logo.Dispose();$bgGrad.Dispose();$titleFont.Dispose();$ink.Dispose();$format.Dispose()}
