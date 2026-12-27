const Svg = ({ children }: { children: React.ReactNode }) => (
  <svg className="icon-svg" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    {children}
  </svg>
);
export const BackIcon = () => <Svg><path d="M13 8H3M7 4 3 8l4 4" /></Svg>;
export const UpIcon = () => <Svg><path d="M8 13V3M4 7l4-4 4 4" /></Svg>;
export const FolderIcon = () => <Svg><path d="M1.75 4.25a1 1 0 0 1 1-1h3l1.5 1.5h6a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-10.5a1 1 0 0 1-1-1z" /></Svg>;
export const SortAscIcon = () => <Svg><path d="M8 13V3M4 7l4-4 4 4" /></Svg>;
export const SortDescIcon = () => <Svg><path d="M8 3v10M4 9l4 4 4-4" /></Svg>;
export const PlayIcon = () => <Svg><path d="M5 3.25v9.5L12.5 8z" /></Svg>;
export const AudioIcon = () => <Svg><path d="M6 11.5V3l7-1.5v8.5" /><circle cx="4.5" cy="11.5" r="1.5" /><circle cx="11.5" cy="10" r="1.5" /></Svg>;
export const BrokenImageIcon = () => <Svg><path d="M2.5 2.5h11v11h-11zM2.5 10.5l3-3 3 3 2-2 3 3M9.5 6h.01" /></Svg>;
export const CloudIcon = () => <Svg><path d="M4.75 12.5a2.75 2.75 0 0 1-.3-5.48 3.75 3.75 0 0 1 7.2-.27 2.9 2.9 0 0 1-.15 5.75z" /></Svg>;
export const CheckIcon = () => <Svg><path d="M3.5 8.5l3 3 6-7" /></Svg>;
export const PauseIcon = () => <Svg><path d="M5 3.5v9M11 3.5v9" /></Svg>;
export const VolumeIcon = () => <Svg><path d="M2.5 6v4h2.5l3.5 3V3L5 6zM11 5.5a3.5 3.5 0 0 1 0 5" /></Svg>;
export const ChevronLeftIcon = () => <Svg><path d="M10 3 5 8l5 5" /></Svg>;
export const ChevronRightIcon = () => <Svg><path d="M6 3l5 5-5 5" /></Svg>;
export const FullscreenIcon = () => <Svg><path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" /></Svg>;
export const PrivateIcon = () => <Svg><path d="M1.5 8s2.4-4.25 6.5-4.25S14.5 8 14.5 8s-2.4 4.25-6.5 4.25S1.5 8 1.5 8zM2.5 2.5l11 11" /><circle cx="8" cy="8" r="1.75" /></Svg>;
export const MoreIcon = () => <Svg><path d="M3.5 8h.01M8 8h.01M12.5 8h.01" strokeWidth="2.4" /></Svg>;
export const MiniIcon = () => <Svg><path d="M13.5 7V3.5h-11v9H7M8.5 9h5v3.5h-5z" /></Svg>;
export const FilmIcon = () => <Svg><path d="M2.5 3.5h11v9h-11zM5 3.5v9M11 3.5v9M2.5 6h2.5M2.5 10h2.5M11 6h2.5M11 10h2.5" /></Svg>;
export const InfoIcon = () => <Svg><circle cx="8" cy="8" r="6" /><path d="M8 7.25v4M8 4.75h.01" /></Svg>;
export const CloseIcon = () => <Svg><path d="M3.5 3.5l9 9M12.5 3.5l-9 9" /></Svg>;
export const DriveIcon = () => <Svg><path d="M2 9.5h12v3.5H2zM2 9.5l1.75-6h8.5L14 9.5M11.5 11.25h.01" /></Svg>;
export const PinIcon = () => <Svg><path d="M6 2.5h4M7 2.5v4L4.5 9h7L9 6.5v-4M8 9v4.5" /></Svg>;
export const ClockIcon = () => <Svg><circle cx="8" cy="8" r="5.75" /><path d="M8 4.75V8l2.25 1.5" /></Svg>;
export const SidebarIcon = () => <Svg><path d="M2.5 3h11v10h-11zM6 3v10" /></Svg>;
export const PictureIcon = () => <Svg><path d="M2.5 3h11v10h-11zM2.5 11l3.5-3.5 2.5 2.5 1.5-1.5 3.5 3.5" /><circle cx="10.5" cy="5.75" r="1" /></Svg>;
export const DownloadIcon = () => <Svg><path d="M8 2.5v8M4.75 7.25 8 10.5l3.25-3.25M2.5 13.5h11" /></Svg>;
export const MutedIcon = () => <Svg><path d="M2.5 6v4h2.5l3.5 3V3L5 6zM10.5 6l3 4M13.5 6l-3 4" /></Svg>;
export const RepeatIcon = () => <Svg><path d="M2.5 7.5v-1a2 2 0 0 1 2-2h8M10.5 2.5l2 2-2 2M13.5 8.5v1a2 2 0 0 1-2 2h-8M5.5 13.5l-2-2 2-2" /></Svg>;
export const RepeatOneIcon = () => <Svg><path d="M2.5 7.5v-1a2 2 0 0 1 2-2h8M10.5 2.5l2 2-2 2M13.5 8.5v1a2 2 0 0 1-2 2h-8M5.5 13.5l-2-2 2-2M7.25 7.25 8 6.75v3" /></Svg>;
export const ShuffleIcon = () => <Svg><path d="M2 4.5h2c3.5 0 4.5 7 8 7h2M12 9.5l2 2-2 2M2 11.5h2c1.3 0 2.2-1 2.9-2.3M14 4.5h-2c-1.3 0-2.2 1-2.9 2.3M12 2.5l2 2-2 2" /></Svg>;
export const ZoomInIcon = () => <Svg><circle cx="7" cy="7" r="4.5" /><path d="M10.25 10.25 13.5 13.5M5 7h4M7 5v4" /></Svg>;
export const ZoomOutIcon = () => <Svg><circle cx="7" cy="7" r="4.5" /><path d="M10.25 10.25 13.5 13.5M5 7h4" /></Svg>;
export const SettingsIcon = () => <Svg><path d="M2.5 4.5h6M11.5 4.5h2M2.5 11.5h2M7.5 11.5h6" /><circle cx="10" cy="4.5" r="1.5" /><circle cx="6" cy="11.5" r="1.5" /></Svg>;
export const CameraIcon = () => <Svg><path d="M2 5.5h3l1.25-2h3.5L11 5.5h3v7H2z" /><circle cx="8" cy="9" r="2.25" /></Svg>;
export const SplitIcon = () => <Svg><path d="M8 2v12M3 5.5 5.5 8 3 10.5M13 5.5 10.5 8l2.5 2.5" /></Svg>;
export const PlusIcon = () => <Svg><path d="M8 3v10M3 8h10" /></Svg>;
export const PanesIcon = () => <Svg><path d="M2.5 3h11v10h-11zM8 3v10" /></Svg>;
export const CutOutIcon = () => <Svg><path d="M2.5 8h3M10.5 8h3M6 4.5l4 7M10 4.5l-4 7" /></Svg>;
