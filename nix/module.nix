# Import once; inert until hardware.nvidia.package is an nvdriver package (lib.nvidiaPackage).
# NixOS's hardware.nvidia module still does the work (userspace, firmware, GL/Vulkan ICDs,
# nvidia-smi); this adds what differs for nvidia_rs:
#  - stock module names (nvidia, nvidia_uvm, nvidia_modeset, nvidia_drm) resolve to nvidia_rs,
#    which never autoloads. Like install.sh, only nvidia_rs is loaded: nvidia_rs_modeset and
#    nvidia_rs_drm are installed, but load only when asked for by name
#  - nvidia_rs parameters: GPUs to own, GSP-RM boot path and ABI, reported driver version
#  - /dev/nvidia-rs-* bind-mounted onto the /dev/nvidia* paths libcuda and NVML open
#  - the GV100/Maxwell/Pascal firmware packs install.sh extracts from the 580.178.04 installer
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.hardware.nvidia;
  nv = cfg.package.nvdriver or null;
  active = cfg.enabled && nv != null;

  bindNode = pkgs.writeShellApplication {
    name = "nvdriver-bind-node";
    runtimeInputs = [pkgs.coreutils pkgs.util-linux];
    text = ''
      node=$1
      case "$node" in
        nvidia-rs-rmapi-ctl) dst=/dev/nvidiactl ;;
        nvidia-rs-uvm) dst=/dev/nvidia-uvm ;;
        nvidia-rs-rmapi-gpu[0-9]*) dst=/dev/nvidia''${node#nvidia-rs-rmapi-gpu} ;;
        *)
          echo "nvdriver-bind-node: not an nvdriver node: $node" >&2
          exit 2
          ;;
      esac
      src=/dev/$node
      [ -c "$src" ] || exit 0
      want=$(stat -Lc '%t:%T' "$src")
      if mountpoint -q "$dst"; then
        [ "$(stat -Lc '%t:%T' "$dst")" = "$want" ] && exit 0
        umount "$dst"
      fi
      [ -e "$dst" ] || touch "$dst"
      mount --bind "$src" "$dst"
    '';
  };

  renderValue = v:
    if lib.isBool v
    then
      (
        if v
        then "1"
        else "0"
      )
    else toString v;
in {
  options.hardware.nvdriver.moduleParams = lib.mkOption {
    type = lib.types.attrsOf (lib.types.oneOf [lib.types.bool lib.types.int lib.types.str]);
    default = {};
    example = {
      pci_target = "0000:01:00.0";
      v100_hbm_ndiv = 0;
    };
    description = ''
      Parameters for nvidia_rs (README, "Install & Useful Module Options"), on top of the defaults
      set when hardware.nvidia.package is an nvdriver package: pci_target = "*",
      runtime_engines = 1, and gsp_abi / ga10x_gsp / driver_version matching the userspace. The stock
      hardware.nvidia.moduleParams only accepts NVIDIA's module names, and modprobe applies
      `options nvidia ...` only when the module is loaded under that alias, so these go here.
    '';
  };

  config = lib.mkIf active {
    hardware.nvdriver.moduleParams = lib.mapAttrs (_: lib.mkDefault) {
      # every NVIDIA display-class device; a BDF list ("0000:01:00.0,...") leaves the rest alone
      pci_target = "*";
      # boot the engines at first open and keep them for RM API / UVM clients (README Quick Start)
      runtime_engines = true;
      gsp_abi = nv.gspAbi;
      # the GSP-RM boot path on Turing..Blackwell: ga10x*.rs (580.178.04 only) or gsp_bringup's
      ga10x_gsp = nv.ga10xGsp;
      driver_version = nv.driverVersion;
    };

    boot = {
      # nvidia_rs has no PCI aliases, so nothing would load it on its own
      kernelModules = ["nvidia_rs"];
      extraModprobeConfig = lib.concatStringsSep "\n" [
        "alias nvidia nvidia_rs"
        # UVM is built into nvidia_rs (/dev/nvidia-rs-uvm)
        "alias nvidia_uvm nvidia_rs"
        # the stock module loads these with services.xserver.enable; keep them to nvidia_rs, as
        # install.sh blocks them, rather than loading nvidia_rs_modeset / nvidia_rs_drm
        "alias nvidia_modeset nvidia_rs"
        "alias nvidia_drm nvidia_rs"
        "options nvidia_rs ${lib.concatStringsSep " " (lib.mapAttrsToList (k: v: "${k}=${renderValue v}") config.hardware.nvdriver.moduleParams)}"
      ];
    };

    # nvidia-rs/580.178.04/*.fw, next to the stock GSP firmware hardware.nvidia installs
    hardware.firmware = [nv.firmware];

    services.udev.extraRules = ''
      ACTION=="add", SUBSYSTEM=="misc", KERNEL=="nvidia-rs-rmapi-ctl|nvidia-rs-rmapi-gpu[0-9]*|nvidia-rs-uvm", TAG+="systemd", ENV{SYSTEMD_WANTS}+="nvdriver-bind@%k.service"
    '';

    # one instance per node, so a GPU node that appears while another is being bound is not missed
    systemd.services."nvdriver-bind@" = {
      description = "Bind /dev/%i onto its NVIDIA device path";
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${lib.getExe bindNode} %i";
        # the toolkit regenerates its CDI spec on the `nvidia` module's udev event, which nvidia_rs
        # never sends; do it once the node it will list is in place
        ExecStartPost =
          lib.mkIf config.hardware.nvidia-container-toolkit.enable
          "${lib.getExe' config.systemd.package "systemctl"} --no-block restart nvidia-container-toolkit-cdi-generator.service";
      };
    };
  };
}
