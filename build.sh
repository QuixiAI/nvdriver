#!/bin/bash
source $HOME/.cargo/env
cd $HOME/nvdriver-build/nvdriver
echo "BUILD START $(date)"
make modules
echo "MODULES_RC=$?"
make uvm-bridge
echo "UVM_RC=$?"
make modeset-bridge
echo "MODESET_RC=$?"
echo "BUILD DONE $(date)"
