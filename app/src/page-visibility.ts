// A window that is hidden, minimized or covered has nobody to show a live
// reading to. Its pollers stop, and when it comes back each one reads once
// straight away. (Recording and its verification run in the native side and
// never depend on a window being visible.)
export const pageVisible=():boolean=>typeof document==="undefined"||document.visibilityState!=="hidden";

/** Runs `start` while the page is visible and `stop` (its return value) while it is not. */
export function runWhileVisible(start:()=>()=>void):()=>void{
  let stop:(()=>void)|null=null;
  const sync=()=>{
    if(pageVisible()){if(!stop)stop=start();}
    else if(stop){const end=stop;stop=null;end();}
  };
  if(typeof document!=="undefined")document.addEventListener("visibilitychange",sync);
  sync();
  return()=>{
    if(typeof document!=="undefined")document.removeEventListener("visibilitychange",sync);
    const end=stop;stop=null;end?.();
  };
}
