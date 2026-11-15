{ pkgs, module }:

pkgs.testers.runNixOSTest {
  name = "recon-service";
  nodes.machine = { config, ... }: {
    imports = [ module ];
    services.recon = {
      enable = true;
      externalUrl = "https://recon.test";
      passwordHashFile = "/run/recon-password-hash";
    };
    # Synthetic test credential only; production uses an external runtime secret.
    systemd.services.recon-test-credential = {
      before = [ "recon.service" ];
      requiredBy = [ "recon.service" ];
      serviceConfig.Type = "oneshot";
      script = ''
        umask 077
        printf '%s' 'synthetic-test-password' | ${pkgs.lib.getExe config.services.recon.package} --hash-password > /run/recon-password-hash
      '';
    };
    services.caddy = {
      enable = true;
      virtualHosts."https://recon.test".extraConfig = ''
        tls internal
        reverse_proxy 127.0.0.1:7310
      '';
    };
    networking.hosts."127.0.0.1" = [ "recon.test" ];
    environment.systemPackages = [ pkgs.curl ];
  };
  testScript = ''
    start_all()
    machine.wait_for_unit("recon.service")
    machine.wait_for_unit("caddy.service")
    machine.wait_for_open_port(443)
    machine.succeed("curl -fk https://recon.test/health")
    machine.succeed("curl -sk -D /tmp/login-headers -c /tmp/cookies -H 'Origin: https://recon.test' --data 'password=synthetic-test-password' https://recon.test/login")
    headers = machine.succeed("cat /tmp/login-headers")
    assert " 303" in headers, headers
    assert "Secure" in headers, headers
    machine.succeed("curl -fk -b /tmp/cookies https://recon.test/ | grep 'No imports yet'")
    machine.succeed("test $(stat -c %a /var/lib/recon) = 700")
    machine.succeed("systemctl stop recon")
    machine.succeed("test $(systemctl show recon -p ExecMainStatus --value) = 0")
    machine.succeed("systemctl start recon")
    machine.wait_for_unit("recon.service")
    machine.succeed("test $(curl -sk -o /dev/null -w '%{http_code}' -b /tmp/cookies https://recon.test/) = 303")
  '';
}
