"""Finder launcher entry point; py2app has initialized our bundled CPython."""
import sys

sys.dont_write_bytecode=True
import os
import runpy

directory=os.path.join(os.environ['RESOURCEPATH'],'app')
sys.path.insert(0,directory)
runpy.run_path(os.path.join(directory,'desktop.py'),run_name='__main__')
