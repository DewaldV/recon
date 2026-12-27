{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.recon;
in
{
  options.services.recon = {
    enable = lib.mkEnableOption "Recon reconciliation service";
    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "Recon package to run.";
    };
    listenAddress = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1";
      description = "Loopback backend address (bracket IPv6 addresses).";
    };
    port = lib.mkOption {
      type = lib.types.port;
      default = 7310;
      description = "Backend HTTP port; proxy through Caddy for HTTPS.";
    };
    externalUrl = lib.mkOption {
      type = lib.types.str;
      example = "https://recon.example.org";
      description = "Exact browser-facing origin, without a path. Used for Host/Origin checks and secure cookies.";
    };
    passwordHashFile = lib.mkOption {
      type = lib.types.str;
      example = "/run/agenix/recon-password-hash";
      description = "Runtime file containing an Argon2id hash made by recon --hash-password. Copied using systemd credentials; never put this secret in the Nix store.";
    };
    monzoClientFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "/run/agenix/recon-monzo-client";
      description = "Runtime JSON file with the Monzo OAuth client_id and client_secret, used to connect before running transfers. Copied using systemd credentials; never put this secret in the Nix store. Register <externalUrl>/monzo/callback as the client's redirect URL.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion =
          lib.hasPrefix "/" cfg.passwordHashFile && !(lib.hasPrefix "/nix/store/" cfg.passwordHashFile);
        message = "services.recon.passwordHashFile must be an absolute runtime path outside the Nix store.";
      }
      {
        assertion =
          cfg.monzoClientFile == null
          || (lib.hasPrefix "/" cfg.monzoClientFile && !(lib.hasPrefix "/nix/store/" cfg.monzoClientFile));
        message = "services.recon.monzoClientFile must be an absolute runtime path outside the Nix store.";
      }
    ];
    users.groups.recon = { };
    users.users.recon = {
      isSystemUser = true;
      group = "recon";
      home = "/var/lib/recon";
    };
    systemd.services.recon = {
      description = "Recon reconciliation service";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      environment.HOME = "/var/lib/recon";
      serviceConfig = {
        User = "recon";
        Group = "recon";
        StateDirectory = "recon";
        StateDirectoryMode = "0700";
        WorkingDirectory = "/var/lib/recon";
        UMask = "0077";
        LoadCredential = [
          "password-hash:${cfg.passwordHashFile}"
        ]
        ++ lib.optional (cfg.monzoClientFile != null) "monzo-client:${cfg.monzoClientFile}";
        ExecStart = lib.escapeShellArgs (
          [
            (lib.getExe cfg.package)
            "--data-dir"
            "/var/lib/recon"
            "--listen"
            "${cfg.listenAddress}:${toString cfg.port}"
            "--external-url"
            cfg.externalUrl
            "--password-hash-file"
            "%d/password-hash"
          ]
          ++ lib.optionals (cfg.monzoClientFile != null) [
            "--monzo-client-file"
            "%d/monzo-client"
          ]
        );
        Restart = "on-failure";
        RestartSec = 5;
        TimeoutStopSec = 300;
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        RestrictNamespaces = true;
        LockPersonality = true;
        CapabilityBoundingSet = "";
        RestrictAddressFamilies = [
          "AF_UNIX"
          "AF_INET"
          "AF_INET6"
        ];
      };
    };
  };
}
