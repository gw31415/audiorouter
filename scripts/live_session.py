"""Private, temporary AudioRouter daemon for the live HAL probes."""
import json
import os
import subprocess
import time


class Session:
    def __init__(self, router, directory):
        self.router = router
        self.env = dict(os.environ, AUDIOROUTER_HOME=str(directory))
        self.devices = {}
        self.call("service.start")
        try:
            self.call("config.init")
            if not self.call("driver.status")["available"]:
                raise RuntimeError("Requires the installed AudioRouter 0.6 driver (arv2)")
        except BaseException:
            self.call("service.stop")
            raise

    def call(self, op, **args):
        proc = subprocess.run([self.router, "rpc", op, "--input", "-", "--json"],
                              text=True, input=json.dumps(args), capture_output=True, env=self.env)
        response = json.loads(proc.stdout)
        if not response["ok"] or response.get("runtime_error"):
            raise RuntimeError(f"{op}: {response}")
        return response["data"]

    def create(self, name, low_latency=True):
        self.call("virtual.create", id=name, channels=2, low_latency=low_latency)
        self.devices[name] = None
        uid = self.call("virtual.show", id=name)["uid"]
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            for device in self.call("device.list")["all"]:
                if device["uid"] == uid and device["name"] == name:
                    self.devices[name] = device["id"]
                    return uid.encode()
            time.sleep(.05)
        raise RuntimeError(f"no matching endpoint for {name} ({uid})")

    def remove(self, name):
        self.call("virtual.remove", id=name)
        del self.devices[name]

    def close(self):
        try:
            self.call("graph.apply", graph={})
        finally:
            try:
                for name in reversed(list(self.devices)):
                    self.remove(name)
            finally:
                self.call("service.stop")
