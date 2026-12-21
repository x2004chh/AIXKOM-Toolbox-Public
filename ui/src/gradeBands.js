export const bands = [
  ['red','红色','#db635e'], ['orange','橙色','#e69453'], ['yellow','黄色','#cfb94b'],
  ['green','绿色','#75a46f'], ['aqua','青色','#50aaa8'], ['blue','蓝色','#5e8cbf'],
  ['purple','紫色','#9480bf'], ['magenta','洋红','#c87fb2'],
];

// Pick the dominant band at the displayed sRGB hue. The boundaries approximate
// the measured crossover of adjoining native HSL bands on an sRGB hue sweep.
export function bandAtPixel(image, x, y) {
  if (!image?.naturalWidth || !image.naturalHeight) return null;
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 1;
  const context = canvas.getContext('2d');
  const px = Math.min(image.naturalWidth-1, Math.floor(image.naturalWidth*x));
  const py = Math.min(image.naturalHeight-1, Math.floor(image.naturalHeight*y));
  context.drawImage(image, px, py, 1, 1, 0, 0, 1, 1);
  const [r,g,b,alpha] = context.getImageData(0,0,1,1).data;
  if (!alpha) return {message:'这里是透明区域，请点商品上有颜色的位置。'};
  const high = Math.max(r,g,b);
  const chroma = high - Math.min(r,g,b);
  if (chroma < 8 || chroma < high*.06) return {message:'这里接近黑、白或灰，可用分段曲线调整明暗。'};
  const sector = high === r ? (g-b)/chroma : high === g ? (b-r)/chroma+2 : (r-g)/chroma+4;
  const hue = (sector*60+360)%360;
  const limits = [17,41,80,164,197,248,290,341];
  const index = limits.findIndex(limit => hue < limit);
  const [key,label] = bands[index < 0 ? 0 : index];
  return {key, message:'已选中'+label+'通道'};
}
