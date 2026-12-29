import { SupportedLocale } from "./types";

const MAINTENANCE_RU: Record<string, { title: string; description: string }> = {
  icon_cache: {
    title: "Сброс кэша иконок и миниатюр Windows",
    description:
      "Очищает повреждённые базы кэша иконок и миниатюр и перезапускает Проводник Windows для восстановления отображения значков.",
  },
  dns_flush: {
    title: "Очистка кэша DNS-резолвера",
    description:
      "Сбрасывает локальный кэш DNS-клиента для устранения ошибок разрешения доменов и устаревших сетевых записей.",
  },
  search_index: {
    title: "Перестроение индекса поиска Windows",
    description:
      "Сбрасывает базу Windows Search (Windows.edb) для устранения зависаний поиска и высокой фоновой нагрузки на диск.",
  },
  update_cache: {
    title: "Очистка кэша загрузок Windows Update",
    description:
      "Останавливает службу обновлений и очищает накопившиеся или повреждённые файлы загрузок в SoftwareDistribution.",
  },
  winsxs_cleanup: {
    title: "Очистка хранилища компонентов WinSxS (COM / DISM)",
    description:
      "Выполняет штатную очистку обновлений Windows через COM IEmptyVolumeCache2 и DISM /StartComponentCleanup для безопасного сжатия C:\\Windows\\WinSxS.",
  },
  windows_old_cleanup: {
    title: "Удаление предыдущей установки Windows (Windows.old)",
    description:
      "Удаляет остатки прошлой версии ОС (C:\\Windows.old) через штатный системный COM-обработчик Previous Installations.",
  },
  driver_store_prune: {
    title: "Очистка устаревших драйверов (DriverStore)",
    description:
      "Находит через pnputil неактивные старые версии сторонних драйверов (GPU, чипсет и др.) и удаляет только неиспользуемые копии, сохраняя активные и новейшие.",
  },
  create_restore_point: {
    title: "Создать точку восстановления Windows",
    description:
      "Создаёт штатную точку восстановления системы (SRSetRestorePointW) перед глубокой очисткой WinSxS, драйверов или удалением программ.",
  },
  network_reset: {
    title: "Сброс стека TCP/IP и Winsock",
    description:
      "Возвращает каталог Winsock и параметры сети TCP/IP к системным значениям по умолчанию.",
  },
  print_queue: {
    title: "Сброс зависшей очереди печати",
    description:
      "Очищает зависшие задания в папке PRINTERS и перезапускает диспетчер печати Windows.",
  },
  audio_service: {
    title: "Перезапуск аудиослужб Windows",
    description:
      "Перезапускает Audiosrv и AudioEndpointBuilder для восстановления звука после сбоя драйвера без перезагрузки ПК.",
  },
  time_sync: {
    title: "Синхронизация системного времени (NTP)",
    description:
      "Запускает службу времени Windows и выполняет принудительную синхронизацию часов (/resync /force).",
  },
  store_cache: {
    title: "Сброс кэша Microsoft Store (wsreset)",
    description:
      "Очищает кэш манифестов Microsoft Store для исправления зависших установок и обновлений приложений.",
  },
  system_integrity: {
    title: "Проверка целостности системы (DISM и SFC)",
    description:
      "Запускает DISM /RestoreHealth и sfc /scannow для поиска и автоматического восстановления повреждённых системных файлов Windows.",
  },
};

const RULE_NAME_RU: Record<string, string> = {
  windows_recycle_bin: "Корзина Windows",
  windows_temp: "Временные файлы Windows (Windows\\Temp)",
  user_temp: "Временные файлы пользователя (%TEMP%)",
  windows_update_cache: "Кэш обновлений Windows Update",
  delivery_optimization: "Кэш оптимизации доставки Windows",
  windows_error_reporting: "Отчёты об ошибках Windows (WER)",
  crash_dumps: "Дампы сбоев приложений (CrashDumps)",
  directx_shader_cache: "Кэш шейдеров DirectX (D3DSCache)",
  nvidia_shader_cache: "Кэш шейдеров NVIDIA (DXCache / GLCache)",
  windows_nvidia_locallow: "Кэш шейдеров NVIDIA в LocalLow за вычетом последних 7 дней",
  windows_system_installer_patch_cache: "Windows Installer — защищённые патчи",
  amd_shader_cache: "Кэш шейдеров AMD",
  intel_shader_cache: "Кэш шейдеров Intel",
  squirrel_temp: "Остатки установщиков Squirrel (SquirrelTemp)",
  squirrel_old_versions: "Старые версии Squirrel-приложений (app-*)",
  app_crashpad: "Отчёты о сбоях приложений (Crashpad)",
  package_cache_orphans: "Кэш установщиков программ (Package Cache)",
  patch_cache: "Кэш патчей Windows Installer ($PatchCache$)",
  windows_old: "Предыдущая установка Windows (Windows.old)",
};

export function localizeMaintenanceTask(
  id: string,
  fallbackTitle: string,
  fallbackDesc: string,
  locale: SupportedLocale
): { title: string; description: string } {
  if (locale === "ru" && MAINTENANCE_RU[id]) {
    return MAINTENANCE_RU[id];
  }
  return { title: fallbackTitle, description: fallbackDesc };
}

export function localizeRuleName(
  ruleId: string,
  fallbackName: string,
  locale: SupportedLocale
): string {
  if (locale === "ru" && RULE_NAME_RU[ruleId]) {
    return RULE_NAME_RU[ruleId];
  }
  return fallbackName;
}
