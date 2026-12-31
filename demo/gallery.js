const places = [
  ["Mont Blanc", "45°50′ N   06°52′ E"],
  ["Monte Rosa", "45°56′ N   07°52′ E"],
  ["Matterhorn", "45°58′ N   07°39′ E"]
];
function landscape(canvas, edition, view) {
  const ctx = canvas.getContext("2d");
  const palette = [
  ["#923c31", "#f49350", "#ffdca4", "#fff6cd", [97, 36, 43]],
  ["#264870", "#80b7d5", "#f8c6b2", "#fff9ec", [25, 54, 90]],
  ["#110f26", "#544c85", "#fa9e86", "#fff3d4", [29, 29, 65]]
][edition];

  const dpr = Math.min(devicePixelRatio, 2);
  const w = canvas.width = Math.round(canvas.clientWidth * dpr);
  const h = canvas.height = Math.round(canvas.clientHeight * dpr);
  if (!w || !h) return;
  let seed = 901 + view;
  const random = () => (seed = seed * 16807 % 2147483647) / 2147483647;
  const sky = ctx.createLinearGradient(0, 0, 0, h * .69);
  sky.addColorStop(0, palette[0]);
  sky.addColorStop(.56, palette[1]);
  sky.addColorStop(1, palette[2]);
  ctx.fillStyle = sky;
  ctx.fillRect(0, 0, w, h);
  if (edition === 2) {
    for(let i=0; i<400; i++) {
      ctx.fillStyle = "rgba(255,255,255," + random() * .7 + ")";
      ctx.fillRect(random() * w, random() * h * .48, dpr, dpr);
    }
  }
  ctx.fillStyle = palette[3];
  ctx.beginPath();
  ctx.arc(w * .72, h * [.36,.22,.255][edition], Math.min(w,h) * [.11,.07,.089][edition], 0, 2*Math.PI);
  ctx.fill();
  // Midpoint displacement preserves fine ridges at every width.
  for (let layer = 0; layer < 9; layer++) {
    const depth = layer / 8;
    const dark = palette[4];
    const light = [[230,138,92],[157,180,207],[208,135,148]][edition];
    const tint = light.map((v,i) => Math.floor(v*(1-depth)**2 + dark[i]*depth*(1.5-depth)));
    ctx.fillStyle = "rgb(" + tint.join(",") + ")";
    ctx.beginPath();
    ctx.moveTo(0,h);
    function ridge(a,b,left,right,scale) {
      if (b-a<1.6) {ctx.lineTo(b,right);return;}
      const m=(a+b)/2, height=(left+right)/2+(random()-.5)*scale;
      ridge(a,m,left,height,scale*.55);
      ridge(m,b,height,right,scale*.55);
    }
    function point(i) {
      return h*(.455+.054*layer + .074*Math.sin(view*4+i*.69+layer*1.2) + .055*Math.cos(i*1.23+layer*2.1) + .075*(random()-.5));
    }
    let y=point(0);
    ctx.lineTo(0,y);
    for(let i=1;i<=9;i++) {
      const next=point(i);
      ridge((i-1)*w/9,i*w/9,y,next,h*(.09-.055*depth));
      y=next;
    }
    ctx.lineTo(w,h);
    ctx.fill();
  }
  const pixels=ctx.getImageData(0,0,w,h);
  const bytes=pixels.data;
  for(let i=0;i<bytes.length;i+=4) {
    const n=(random()-.5)*13;
    bytes[i]+=n; bytes[i+1]+=n; bytes[i+2]+=n;
  }
  ctx.putImageData(pixels,0,0);
}
const site = document.querySelector("[data-edition]");
if(site) {
  const canvas = site.querySelector("canvas");
  const edition = Number(site.dataset.edition);
  let view = edition;
  const draw = () => {
    landscape(canvas, edition, view);
    document.getElementById("ridge").textContent = "0" + (view + 1) + " / " + places[view][0];
  document.getElementById("location").textContent = places[view][1];
  };
  site.querySelectorAll("button").forEach((button,i) => {
    button.onclick = () => {view=(view+(i?1:2))%3; draw();};
  });
  new ResizeObserver(draw).observe(canvas);
} else {
  document.querySelectorAll("#covers canvas").forEach((canvas, i) => {
    const edition=[0,2,1][i];
    landscape(canvas,edition,edition);
  });
}
