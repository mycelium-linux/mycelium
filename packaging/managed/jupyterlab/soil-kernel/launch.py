#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Launch the Soil kernel from any cwd.

jupyter_client starts the kernel with the server's cwd, not the kernelspec
directory, so a bare `-m soil_kernel` cannot import itself. This launcher pins
sys.path to its own directory and then hands over to IPKernelApp.
"""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ipykernel.kernelapp import IPKernelApp
from soil_kernel import SoilKernel

IPKernelApp.launch_instance(kernel_class=SoilKernel)
