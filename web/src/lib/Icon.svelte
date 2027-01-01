<script lang="ts">
  let { name, size = 22 }: { name: string; size?: number } = $props();
  const paths: Record<string, string> = {
    home: 'M3 11l9-8 9 8v9a2 2 0 0 1-2 2h-4v-7h-6v7H5a2 2 0 0 1-2-2z',
    wifi: 'M2 9a15 15 0 0 1 20 0M5.5 12.5a10 10 0 0 1 13 0M9 16a5 5 0 0 1 6 0M12 19.5h.01',
    camera: 'M3 8h4l2-3h6l2 3h4v11H3zM12 16a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z',
    video: 'M3 7h13v10H3zM16 10l5-3v10l-5-3',
    send: 'M21 3L10 14M21 3l-7 18-4-7-7-4z',
    clock: 'M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 7v5l3 2',
    bell: 'M18 16H6c1.5-1.5 2-3 2-6a4 4 0 0 1 8 0c0 3 .5 4.5 2 6zM10 19a2 2 0 0 0 4 0',
    shield: 'M12 3l7 3v6c0 4.5-3 7.6-7 9-4-1.4-7-4.5-7-9V6z',
    layers: 'M12 3l9 5-9 5-9-5zM3 13l9 5 9-5',
    lock: 'M6 11h12v10H6zM9 11V8a3 3 0 0 1 6 0v3',
    gear: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 4v6M9 14v6',
    check: 'M4 12.5l5 5L20 6.5',
    alert: 'M12 3L2 20h20zM12 10v4M12 17.5h.01',
    image: 'M4 5h16v14H4zM4 16l5-5 3 3 3-3 5 5M9 9h.01',
    chev: 'M9 5l7 7-7 7',
    refresh: 'M20 12a8 8 0 1 1-2.3-5.6M20 3v5h-5',
    eye: 'M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12zM12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z',
    grid: 'M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z',
    sliders: 'M5 7h9M18 7h1M5 12h3M12 12h7M5 17h11M20 17h-1M16 4.5v5M10 9.5v5M18 14.5v5',
    moon: 'M20 14.5A8.5 8.5 0 1 1 9.5 4a7 7 0 0 0 10.5 10.5z',
    group: 'M8 8a4 4 0 1 0 8 0 4 4 0 0 0-8 0zM4 20c1.5-3.5 4.5-5 8-5s6.5 1.5 8 5',
    reroute: 'M4 6h7a4 4 0 0 1 4 4v8M12 15l3 3 3-3M4 18h4',
    list: 'M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01',
    activity: 'M3 12h4l3-8 4 16 3-8h4',
    download: 'M12 4v11M7 11l5 5 5-5M5 20h14',
    search: 'M11 5a6 6 0 1 0 0 12 6 6 0 0 0 0-12zM16 16l5 5',
  };
</script>
<svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d={paths[name] ?? paths.bell} /></svg>
